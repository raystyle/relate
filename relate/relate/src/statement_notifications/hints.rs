//! The `USING [RANGE|TEXT|POINT] INDEX` / `USING JOIN ON` hint notifications
//! (ADR-0363).
//!
//! Live-verified against 2026.10.1 (2026-11-07/08): a `USING INDEX` hint
//! the catalog cannot serve warns `01N31` — one notification per
//! unfulfilled hint, naming the hinted index — and a `USING JOIN ON` hint
//! warns `01N30` per hint. The typed `USING RANGE INDEX`,
//! `USING TEXT INDEX`, and `USING POINT INDEX` spellings ride the same
//! rule and are named as written in the notification.
//! Relate's planner is not cost-based: it never plans a hint-directed
//! join, so every join hint is unfulfillable. An index hint is served by
//! an index of its binding's kind — a node index on the label for a node
//! hint, a relationship index on the type for a relationship hint — that
//! covers every hinted property and is not a vector index; live fulfills
//! the hint through range, text, point and fulltext indexes alike (an
//! equality, range or string predicate), and never through a vector one.
//! Both kinds are occurrence-scoped (one row per hint, never collapsed),
//! matching live's per-hint reporting.
//!
//! A hint belongs to its own `MATCH` clause and names its own label or
//! join keys — there is no scope whose parts could collide (unlike the
//! 03N95 variable facts) — so unlike that detector there is no
//! accumulator: the hints fire where they are observed, straight into the
//! statement's notification list.

use relate_executor::{IndexFacts, IndexKindSpec};
use relate_ir::{walk_pattern_payloads, PathPattern, PatternPayload};
use relate_model::identifier::{quote_identifier_always, quote_identifier_shaped};
use relate_model::wire::{Notification, NotificationKind};
use relate_model::EntityKind;
use relate_names::SmallName;
use relate_parser::{IndexHint, JoinHint};

/// Fire one `MATCH` clause's hints: each index hint no catalog index of
/// its binding's kind (node or relationship) can serve warns `01N31`, and
/// every join hint warns `01N30`.
pub(super) fn observe(
    notifications: &mut Vec<Notification>,
    patterns: &[PathPattern],
    index_hints: &[IndexHint],
    join_hints: &[JoinHint],
    index_facts: &[IndexFacts],
) {
    observe_index_hints(notifications, patterns, index_hints, index_facts);
    observe_join_hints(notifications, join_hints);
}

/// The `01N31` policy: one notification per index hint no catalog index of
/// its binding's kind can serve.
fn observe_index_hints(
    notifications: &mut Vec<Notification>,
    patterns: &[PathPattern],
    index_hints: &[IndexHint],
    index_facts: &[IndexFacts],
) {
    for hint in index_hints {
        // A hint on a relationship variable (`USING INDEX r:REL(p)`) is
        // served by a relationship index on the type, any other hint by a
        // node index on the label.
        let hinted_kind = hinted_entity_kind(patterns, &hint.variable);
        // Any index of that kind on the hinted label whose property list covers
        // every hinted property (order-insensitive — an exact match or a
        // composite superset) serves the hint, except a vector index:
        // live 2026.10.1 fulfills the hint through range, text, point
        // and fulltext indexes alike for equality, range and string
        // predicates, and never through a vector one (probed 2026-11-08:
        // text/point/fulltext suppress 01N31, vector fires it). A lookup
        // index carries no properties, so the coverage check already
        // excludes it.
        // A variable the pattern never binds (the front end's 42N62 rejects
        // it before planning) has no index kind to serve it.
        let served = hinted_kind.is_some_and(|kind| {
            index_facts.iter().any(|facts| {
                EntityKind::from_relationship_flag(facts.relationship) == kind
                    && facts.kind != IndexKindSpec::Vector
                    && hint
                        .label
                        .with_str(|label| facts.labels.iter().any(|l| l == label))
                    && hint
                        .properties
                        .iter()
                        .all(|p| p.with_str(|prop| facts.properties.iter().any(|x| x == prop)))
            })
        });
        if !served {
            let properties = hint.properties_text();
            notifications.push(Notification::new(
                NotificationKind::HintedIndexNotFound,
                format!(
                    "warn: hinted index does not exist. Unable to create a plan with \
                     '{} :{}({})' because the index does not exist.",
                    hint.kind.as_written(),
                    // The label renders through the canonical display
                    // quoting (bare when plain, backtick-escaped
                    // otherwise — `properties_text` does the same for
                    // the property list), so an exotic name cannot break
                    // the message carrying it.
                    hint.label.with_str(quote_identifier_shaped),
                    properties
                ),
            ));
        }
    }
}

/// The `01N30` policy: every join hint is unfulfillable (the planner never
/// plans a hint-directed join).
fn observe_join_hints(notifications: &mut Vec<Notification>, join_hints: &[JoinHint]) {
    for hint in join_hints {
        // Always backticked (the live-pinned 01N30 spelling), with an
        // embedded backtick escaped through the canonical always-form —
        // a hand-spelled `format!("`{v}`")` could not encode one.
        let variables = hint
            .variables
            .iter()
            .map(|v| v.with_str(quote_identifier_always))
            .collect::<Vec<_>>()
            .join(", ");
        notifications.push(Notification::new(
            NotificationKind::JoinHintUnfulfillable,
            format!(
                "warn: join hint unfulfillable. Unable to create a plan with \
                 'JOIN ON {variables}'. Try to change the join key(s) or restructure \
                 your query."
            ),
        ));
    }
}

/// The role a hint's variable binds as, in one pass over the pattern
/// payloads: a node binding wins over a relationship binding of the same
/// name, exactly the front end's fulfillability tie-break (`relate_front`
/// `VarKind`); `None` when no element binds the name.
fn hinted_entity_kind(patterns: &[PathPattern], variable: &SmallName) -> Option<EntityKind> {
    let (mut binds_node, mut binds_relationship) = (false, false);
    for pattern in patterns {
        walk_pattern_payloads(pattern, &mut |payload| match payload {
            PatternPayload::Node(node) => binds_node |= node.variable.as_ref() == Some(variable),
            PatternPayload::Relationship(rel) => {
                binds_relationship |= rel.variable.as_ref() == Some(variable);
            }
            PatternPayload::Quantified(_) => {}
        });
    }
    match (binds_node, binds_relationship) {
        (true, _) => Some(EntityKind::Node),
        (false, true) => Some(EntityKind::Relationship),
        (false, false) => None,
    }
}
