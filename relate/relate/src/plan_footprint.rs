//! A cached plan's token footprint (ADR-0687): the store tokens the
//! resolved plan reads, and the row counts its counted tokens were priced
//! at when it was compiled.
//!
//! The footprint is what a later commit is checked against — the tokens a
//! plan outside its footprint never reads cannot invalidate it — so it
//! names every token the plan resolved (ADR-0541: labels, relationship
//! types and property keys carry the store's id on the plan), split by
//! the role the read gives it: a label's count is
//! [`PatternStats::label_rows`]', a type's is
//! [`PatternStats::rel_type_rows`]', and a name read as both appears in
//! both lists.
//!
//! The counts are read through the same stats source the plan was
//! compiled with, under the same publication read guard, so each recorded
//! number is the one the planner was told. Beside the per-token counts
//! the footprint records the equality and range seek cardinalities the
//! plan's endpoint pricing read (ADR-0687 decision 5), through the one
//! derivation the planner prices ([`best_seek`]): each seek is recorded
//! with the consult's identity, so admission re-reads its live count
//! without walking the plan again.
//!
//! A name the store had not interned at plan time has no id to stamp
//! (ADR-0687 decision 3): the footprint records that fact, and admission
//! keeps ADR-0503's per-commit check for such an entry.

use relate_ir::{walk_clauses, walk_pattern_payloads, Clause, Expr, PatternPayload};
use relate_names::{
    unresolved, LabelId, NamedToken, PropKeyId, RelTypeId, SmallName, Token, TokenResolver,
};
use relate_planner::{
    best_seek, plan_value_buckets, walk_plan_parts, where_conjuncts_of, LogicalPlan, PatternStats,
    SelectivityBucket,
};

use crate::token_changes::TokenChanges;

/// The cardinality ratio at which a footprint number's move no longer
/// leaves the plan's ordering plausibly intact (ADR-0687 decision 5):
/// `max(planned/live, live/planned) >= 2.0` marks the entry dirty, below
/// it the entry is re-stamped at the current generation and serves. Two
/// times is the smallest move at which the planner's cardinality ordering
/// flips plausibly.
pub(crate) const DRIFT_FACTOR: u64 = 2;

/// One equality or range seek the plan's endpoint pricing read
/// (ADR-0687 decision 5): the winning `(label, property)` pair's names, the
/// op and the bound, and the cardinality [`best_seek`] answered at plan
/// time. The identity is what admission re-reads live, so the drift check
/// needs no second walk of the plan and no positional pairing.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SeekRecord {
    /// The winning pair's label, as the plan knew it.
    pub(crate) label: SmallName,
    /// The indexed property the seek serves.
    pub(crate) prop: SmallName,
    /// [`relate_ir::BinaryOp::Eq`] for the folded point read, the oriented
    /// comparison op for the window.
    pub(crate) op: relate_ir::BinaryOp,
    /// The winning pair's bound expression, as the planner folded or
    /// recognized it.
    pub(crate) bound: Expr,
    /// The count [`best_seek`] answered for this consult at plan time.
    pub(crate) planned: u64,
}

impl SeekRecord {
    /// The seek's live cardinality: the same consult the plan-time pick
    /// answered, re-read through the stats source by name — the one place
    /// the two levels' vocabularies meet ([`unresolved`] resolves the name
    /// through the store's interner exactly as an unresolved plan token
    /// does).
    fn live_rows(&self, stats: &dyn PatternStats) -> Option<u64> {
        let label = unresolved(self.label.clone());
        let prop = unresolved(self.prop.clone());
        if self.op == relate_ir::BinaryOp::Eq {
            stats.equality_rows(&label, &prop, &self.bound)
        } else {
            stats.range_rows(&label, &prop, self.op, &self.bound)
        }
    }
}

/// What one plan reads (ADR-0687 decision 1). The token lists are
/// deduplicated and sorted by id, so the footprint's bytes and its
/// comparisons are order-stable; the seek records keep the clause walk's
/// order and each consult's own identity.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PlanFootprint {
    /// Node labels the plan reads, each with the label row count
    /// [`PatternStats::label_rows`] answered. `None` is the stats
    /// source's decline — the planner priced the label without a count —
    /// never a fabricated zero.
    pub(crate) labels: Vec<(LabelId, Option<u64>)>,
    /// Relationship types the plan reads, in the relationship-type
    /// dictionary's typed id space (ADR-0900), each with
    /// [`PatternStats::rel_type_rows`].
    pub(crate) rel_types: Vec<(RelTypeId, Option<u64>)>,
    /// Property keys the plan reads. No per-token count: the planner
    /// prices a key only through a `(label, key)` pair consult, which
    /// charges no token of its own (ADR-0687 decision 5).
    pub(crate) prop_keys: Vec<PropKeyId>,
    /// The equality and range seeks the plan's endpoint pricing read
    /// (ADR-0687 decision 5), one per winning consult in the clause walk's
    /// order — each carrying the count [`best_seek`] answered, so the
    /// drift check re-reads that same consult live.
    pub(crate) seeks: Vec<SeekRecord>,
    /// The selectivity bucket of every term the plan priced from a value
    /// (ADR-0712 decision 1), in [`plan_value_buckets`]' order: `None` for
    /// a term the default table or the distribution priced. Empty when no
    /// term was priced from a value, and then never re-checked.
    pub(crate) buckets: Vec<Option<SelectivityBucket>>,
    /// Whether any name the plan reads was absent from the store (or left
    /// unresolved) at plan time (ADR-0687 decision 3): such a name has no
    /// id to stamp, and a later commit can intern it, so an entry carrying
    /// one keeps ADR-0503's any-commit check instead of the footprint's.
    pub(crate) absent: bool,
}

impl PlanFootprint {
    /// The newest generation at which any token the plan reads changed
    /// (ADR-0687 decision 1): admission compares it with the entry's plan
    /// generation — not after it, the entry is clean. The one spelling of
    /// the footprint's stamp read; `last_changed` is the store's
    /// per-token table read under the publication read guard.
    pub(crate) fn newest_change(&self, table: &TokenChanges) -> u64 {
        let newest_label = self
            .labels
            .iter()
            .map(|(id, _)| table.last_changed_label(*id))
            .max()
            .unwrap_or(0);
        let newest_rel_type = self
            .rel_types
            .iter()
            .map(|(id, _)| table.last_changed_rel_type(*id))
            .max()
            .unwrap_or(0);
        let newest_token = self
            .prop_keys
            .iter()
            .map(|id| table.last_changed(*id))
            .max()
            .unwrap_or(0);
        newest_label.max(newest_rel_type).max(newest_token)
    }

    /// Whether the buckets recorded at plan time no longer hold for the
    /// values `stats` reads (ADR-0712 decision 2): `plan`'s terms priced
    /// again through the one function the footprint recorded them with,
    /// min/max arithmetic against the published key statistics. A term
    /// that cannot be priced now (a null or NaN parameter) is skipped —
    /// the cached plan is the best answer for a value with no price, and
    /// it stays checked for the next hit; a priced term in another bucket
    /// is a move.
    pub(crate) fn values_moved(&self, plan: &LogicalPlan, stats: &dyn PatternStats) -> bool {
        if self.buckets.is_empty() {
            return false;
        }
        let now = plan_value_buckets(plan, stats);
        // a different number of slots is a different pricing (a label lost
        // its count, an index now serves a bound): never zipped to the
        // shorter side
        now.len() != self.buckets.len()
            || self
                .buckets
                .iter()
                .zip(&now)
                .any(|(recorded, now)| matches!((recorded, now), (Some(a), Some(b)) if a != b))
    }

    /// Whether any recorded cardinality — a token's row count or a seek's
    /// count — has moved past [`DRIFT_FACTOR`] from the number this plan
    /// was priced at (ADR-0687 decision 5), read live through `stats` —
    /// the same stats source the plan was compiled with. A token whose
    /// recorded or live count is unknown is skipped: a decline is never
    /// read as zero drift-free.
    pub(crate) fn drift_past_threshold(&self, stats: &dyn PatternStats) -> bool {
        let label_moved = |(id, planned): &(LabelId, Option<u64>)| {
            planned.is_some_and(|planned| {
                stats
                    .label_rows(&id_label_token(*id))
                    .is_some_and(|live| moved_past(planned, live))
            })
        };
        let type_moved = |(id, planned): &(RelTypeId, Option<u64>)| {
            planned.is_some_and(|planned| {
                stats
                    .rel_type_rows(&id_rel_type_token(*id))
                    .is_some_and(|live| moved_past(planned, live))
            })
        };
        self.labels.iter().any(label_moved)
            || self.rel_types.iter().any(type_moved)
            // Each recorded seek re-reads its own consult, so a moved count
            // is drift and a declined one is never read as no-drift.
            || self.seeks.iter().any(|seek| {
                seek.live_rows(stats)
                    .is_some_and(|live| moved_past(seek.planned, live))
            })
    }
}

/// A recorded label id as the [`NamedToken`] the stats source re-reads it
/// by: [`Token::Id`] answers the id without consulting the name, so the
/// empty name beside it is never read (`GraphStats::id_of_label`'s dispatch).
fn id_label_token(id: LabelId) -> NamedToken<LabelId> {
    (SmallName::from_name(""), Token::Id(id))
}

/// [`id_label_token`] for a relationship type, in the relationship-type
/// dictionary's typed id space.
fn id_rel_type_token(id: RelTypeId) -> NamedToken<RelTypeId> {
    (SmallName::from_name(""), Token::Id(id))
}

/// Whether `live` moved from `planned` by [`DRIFT_FACTOR`] or more, either
/// direction — the integer form of `max(planned/live, live/planned) >=
/// 2.0`, exact at the threshold and total over a zero count (which is an
/// infinite ratio against any non-zero one).
fn moved_past(planned: u64, live: u64) -> bool {
    let (low, high) = if planned <= live {
        (planned, live)
    } else {
        (live, planned)
    };
    high != low && high >= low.saturating_mul(DRIFT_FACTOR)
}

/// One token a plan resolves, carrying the role that fixes its id kind
/// (ADR-0900): a label list's label dictionary, a relationship-type list's
/// relationship-type dictionary, or a property-key position's key
/// dictionary. The one shape the plan walk hands its sink, so the role
/// dispatch is written here once instead of once per consumer.
#[derive(Clone, Copy, Debug)]
enum PlanToken<'a> {
    Label(&'a SmallName, Token<LabelId>),
    RelType(&'a SmallName, Token<RelTypeId>),
    Key(&'a SmallName, Token<PropKeyId>),
}

impl PlanToken<'_> {
    /// Whether planning left this token without a store id — an absent name
    /// has no id to stamp, and a name planning left unresolved was never
    /// resolved against this store (ADR-0687 decision 3, ADR-0541's
    /// coverage). Only [`Token::Id`] is a footprint token.
    fn is_uninterned(self) -> bool {
        match self {
            Self::Label(_, token) => token.id().is_none(),
            Self::RelType(_, token) => token.id().is_none(),
            Self::Key(_, token) => token.id().is_none(),
        }
    }

    /// Whether this is a [`Token::Absent`] the resolver has since interned
    /// — the one change a concurrent commit can make go stale;
    /// [`Token::Unresolved`] already looks its name up at execution time
    /// and [`Token::Id`] needs no lookup. The role picks the resolver
    /// method, so no consumer re-spells the dispatch.
    fn absent_now_interned(self, resolver: &dyn TokenResolver) -> bool {
        match self {
            Self::Label(name, Token::Absent) => {
                name.with_str(|text| resolver.resolve_label(text) != Token::Absent)
            }
            Self::RelType(name, Token::Absent) => {
                name.with_str(|text| resolver.resolve_rel_type(text) != Token::Absent)
            }
            Self::Key(name, Token::Absent) => {
                name.with_str(|text| resolver.resolve_key(text) != Token::Absent)
            }
            Self::Label(..) | Self::RelType(..) | Self::Key(..) => false,
        }
    }
}

/// Visit every token a plan resolves, as one role-carrying [`PlanToken`]:
/// node labels, relationship types, and property keys — a pattern's
/// property keys and a property expression's key alike. The plan walk takes
/// one `&mut` sink per node kind and two of them report tokens, so the
/// caller's single callback is shared through this cell.
fn for_each_plan_token(plan: &LogicalPlan, mut on_token: impl FnMut(PlanToken<'_>)) {
    let on_token = std::cell::RefCell::new(&mut on_token);
    relate_planner::walk_plan(
        plan,
        &mut |clause| {
            let Clause::Match { patterns, .. } = clause else {
                return;
            };
            for pattern in patterns {
                walk_pattern_payloads(pattern, &mut |payload| match payload {
                    PatternPayload::Node(node) => {
                        for (name, token) in &node.labels {
                            (on_token.borrow_mut())(PlanToken::Label(name, *token));
                        }
                        for (name, token) in &node.prop_keys {
                            (on_token.borrow_mut())(PlanToken::Key(name, *token));
                        }
                    }
                    PatternPayload::Relationship(rel) => {
                        for (name, token) in &rel.types {
                            (on_token.borrow_mut())(PlanToken::RelType(name, *token));
                        }
                        for (name, token) in &rel.prop_keys {
                            (on_token.borrow_mut())(PlanToken::Key(name, *token));
                        }
                    }
                    PatternPayload::Quantified(_) => {}
                });
            }
        },
        &mut |expr| {
            if let Expr::Property { key, key_id, .. } = expr {
                (on_token.borrow_mut())(PlanToken::Key(key, *key_id));
            }
        },
        &mut |_| {},
    );
}

/// The token footprint of `plan` and the per-token counts it was planned
/// against (ADR-0687), read through `stats` — the caller passes the same
/// [`crate::stats::GraphPatternStats`] construction the plan was compiled
/// with, under the same publication read guard (ADR-0218), so a recorded
/// count is the one the planner was told.
pub(crate) fn plan_footprint(plan: &LogicalPlan, stats: &dyn PatternStats) -> PlanFootprint {
    let mut labels: Vec<(LabelId, Option<u64>)> = Vec::new();
    let mut rel_types: Vec<(RelTypeId, Option<u64>)> = Vec::new();
    let mut prop_keys: Vec<PropKeyId> = Vec::new();
    let absent = std::cell::Cell::new(false);
    for_each_plan_token(plan, |token| {
        absent.set(absent.get() | token.is_uninterned());
        match token {
            PlanToken::Label(name, token) => {
                if let Some(id) = token.id() {
                    labels.push((id, stats.label_rows(&(name.clone(), token))));
                }
            }
            PlanToken::RelType(name, token) => {
                if let Some(id) = token.id() {
                    rel_types.push((id, stats.rel_type_rows(&(name.clone(), token))));
                }
            }
            PlanToken::Key(_, token) => {
                if let Some(id) = token.id() {
                    prop_keys.push(id);
                }
            }
        }
    });
    let mut seeks: Vec<SeekRecord> = Vec::new();
    walk_plan_parts(plan, &mut |part| {
        walk_clauses(
            part,
            &mut |clause| {
                let Clause::Match {
                    patterns,
                    where_clause,
                    ..
                } = clause
                else {
                    return;
                };
                let conjuncts = where_conjuncts_of(where_clause.as_ref());
                for pattern in patterns {
                    for node in &pattern.nodes {
                        let Some(pick) = best_seek(node, conjuncts.iter().copied(), stats) else {
                            continue;
                        };
                        seeks.push(SeekRecord {
                            label: pick.label.clone(),
                            prop: pick.prop,
                            op: pick.op,
                            bound: pick.bound.clone(),
                            planned: pick.rows,
                        });
                    }
                }
            },
            &mut |_| {},
            &mut |_| {},
        );
    });
    prop_keys.sort_unstable_by_key(|id| *id);
    prop_keys.dedup();
    PlanFootprint {
        labels: counted(labels),
        rel_types: counted(rel_types),
        prop_keys,
        seeks,
        buckets: recorded_buckets(plan, stats),
        absent: absent.get(),
    }
}

/// Whether any token the plan reads lacks a store id at plan time, so the
/// entry has no complete footprint to check (ADR-0687 decision 3).
pub(crate) fn plan_has_absent_tokens(plan: &LogicalPlan) -> bool {
    let found = std::cell::Cell::new(false);
    for_each_plan_token(plan, |token| {
        found.set(found.get() | token.is_uninterned());
    });
    found.get()
}

/// Whether any `Token::Absent` in `plan` has been interned since admission;
/// `Token::Unresolved` already looks up by name at execution time, so only
/// `Token::Absent` can go stale on a concurrent commit.
pub(crate) fn any_absent_token_now_interned(
    plan: &LogicalPlan,
    resolver: &dyn TokenResolver,
) -> bool {
    let found = std::cell::Cell::new(false);
    for_each_plan_token(plan, |token| {
        found.set(found.get() | token.absent_now_interned(resolver));
    });
    found.get()
}

/// The buckets a plan records: every slot of [`plan_value_buckets`], or
/// none at all when no term was priced from a value — a plan with nothing
/// to hold to is never re-checked.
fn recorded_buckets(
    plan: &LogicalPlan,
    stats: &dyn PatternStats,
) -> Vec<Option<SelectivityBucket>> {
    let mut buckets = plan_value_buckets(plan, stats);
    if buckets.iter().all(Option::is_none) {
        buckets.clear();
    }
    buckets
}

/// Each token once, beside the count the stats source answered for it, in
/// id order — the footprint reads a name once however many positions spell
/// it. The dedup is the module's one spelling for every token kind, the
/// same sort-then-dedup the property keys take: sort by id, then drop the
/// repeats.
fn counted<K: Copy + Ord>(mut entries: Vec<(K, Option<u64>)>) -> Vec<(K, Option<u64>)> {
    entries.sort_unstable_by_key(|(id, _)| *id);
    entries.dedup_by_key(|(id, _)| *id);
    entries
}

#[cfg(test)]
mod tests {
    use relate_names::{PropKeyId, Token, TokenResolver};
    use relate_planner::ContainsCount;

    use super::*;

    /// A store that has interned exactly `Person`, `KNOWS` and `age`.
    struct Interned;

    impl TokenResolver for Interned {
        fn resolve_key(&self, name: &str) -> Token<PropKeyId> {
            match name {
                "age" => Token::Id(PropKeyId::from_raw(0)),
                _ => Token::Absent,
            }
        }

        fn resolve_label(&self, name: &str) -> Token<LabelId> {
            // The label dictionary's first label is `Person`, id 0.
            match name {
                "Person" => Token::Id(LabelId::from_raw(0)),
                _ => Token::Absent,
            }
        }

        fn resolve_rel_type(&self, name: &str) -> Token<RelTypeId> {
            // The relationship-type dictionary's first type is `KNOWS`, id 0.
            match name {
                "KNOWS" => Token::Id(RelTypeId::from_raw(0)),
                _ => Token::Absent,
            }
        }
    }

    /// The stats source: a fixed count per role, no consult behaviour.
    struct Rows;

    impl PatternStats for Rows {
        fn label_rows(&self, _label: &NamedToken<LabelId>) -> Option<u64> {
            Some(12)
        }

        fn equality_rows(
            &self,
            _label: &NamedToken<LabelId>,
            _property: &NamedToken<PropKeyId>,
            _value: &Expr,
        ) -> Option<u64> {
            None
        }

        fn contains_rows(
            &self,
            _label: &NamedToken<LabelId>,
            _property: &NamedToken<PropKeyId>,
            _needle: &Expr,
        ) -> Option<ContainsCount> {
            None
        }

        fn rel_type_rows(&self, _rel_type: &NamedToken<RelTypeId>) -> Option<u64> {
            Some(4)
        }
    }

    fn footprint_of(cypher: &str) -> PlanFootprint {
        let query = relate_front::parse_and_lower(cypher).unwrap();
        let plan =
            relate_planner::plan_with_tokens(query, &mut |_| false, &Rows, &Interned).unwrap();
        plan_footprint(&plan, &Rows)
    }

    /// A stats source whose every consult answers a number, so the seek
    /// cardinalities are visible in the footprint.
    struct Counts {
        label: u64,
        equality: u64,
        range: u64,
    }

    impl PatternStats for Counts {
        fn label_rows(&self, _label: &NamedToken<LabelId>) -> Option<u64> {
            Some(self.label)
        }

        fn equality_rows(
            &self,
            _label: &NamedToken<LabelId>,
            _property: &NamedToken<PropKeyId>,
            _value: &Expr,
        ) -> Option<u64> {
            Some(self.equality)
        }

        fn range_rows(
            &self,
            _label: &NamedToken<LabelId>,
            _property: &NamedToken<PropKeyId>,
            _op: relate_ir::BinaryOp,
            _bound: &Expr,
        ) -> Option<u64> {
            Some(self.range)
        }

        fn contains_rows(
            &self,
            _label: &NamedToken<LabelId>,
            _property: &NamedToken<PropKeyId>,
            _needle: &Expr,
        ) -> Option<ContainsCount> {
            None
        }

        fn rel_type_rows(&self, _rel_type: &NamedToken<RelTypeId>) -> Option<u64> {
            Some(0)
        }
    }

    /// The plan `plan_footprint` and `drift_past_threshold` share in the
    /// seek tests: a statement compiled against `stats`.
    fn plan_with(stats: &dyn PatternStats, cypher: &str) -> LogicalPlan {
        let query = relate_front::parse_and_lower(cypher).unwrap();
        relate_planner::plan_with_tokens(query, &mut |_| false, stats, &Interned).unwrap()
    }

    /// The footprint of a statement compiled against `stats`.
    fn footprint_with(stats: &dyn PatternStats, cypher: &str) -> PlanFootprint {
        plan_footprint(&plan_with(stats, cypher), stats)
    }

    /// A one-label MATCH reads that label's id, with the count the stats
    /// source answers for it, and every name resolved: no absent flag.
    #[test]
    fn a_one_label_match_yields_that_label_id() {
        let footprint = footprint_of("MATCH (n:Person) RETURN n");
        assert_eq!(footprint.labels, vec![(LabelId::from_raw(0), Some(12))]);
        assert!(footprint.rel_types.is_empty());
        assert!(footprint.prop_keys.is_empty());
        assert!(!footprint.absent);
    }

    /// A statement that reads no token has an empty footprint.
    #[test]
    fn a_token_free_statement_yields_an_empty_footprint() {
        let footprint = footprint_of("RETURN 1 AS one");
        assert_eq!(footprint, PlanFootprint::default());
    }

    /// Labels, relationship types and property keys each land in their
    /// own list — pattern keys and property expressions alike.
    #[test]
    fn every_token_role_is_collected() {
        let footprint = footprint_of("MATCH (n:Person)-[:KNOWS]->(m) WHERE n.age > 1 RETURN m");
        assert_eq!(footprint.labels, vec![(LabelId::from_raw(0), Some(12))]);
        assert_eq!(footprint.rel_types, vec![(RelTypeId::from_raw(0), Some(4))]);
        assert_eq!(footprint.prop_keys, vec![PropKeyId::from_raw(0)]);
    }

    /// A pattern property key is a footprint token too, and a name read in
    /// several positions is listed once.
    #[test]
    fn pattern_keys_are_collected_once() {
        let footprint = footprint_of("MATCH (n:Person {age: 1}) RETURN n.age AS age");
        assert_eq!(footprint.labels, vec![(LabelId::from_raw(0), Some(12))]);
        assert_eq!(footprint.prop_keys, vec![PropKeyId::from_raw(0)]);
    }

    /// Absent names resolve to no id, so they contribute no footprint
    /// token, and the footprint flags them (ADR-0687 decision 3: the
    /// entry keeps ADR-0503's any-commit check).
    #[test]
    fn absent_names_contribute_no_token_and_set_the_flag() {
        let footprint = footprint_of("MATCH (n:Nobody)-[:NEVER]->(m) WHERE n.nope > 1 RETURN m");
        assert!(footprint.labels.is_empty());
        assert!(footprint.rel_types.is_empty());
        assert!(footprint.prop_keys.is_empty());
        assert!(footprint.absent);
    }

    /// The newest change over the footprint's ids is the maximum of the
    /// per-token stamps across every role — labels, types and keys alike
    /// (ADR-0687 decision 1).
    #[test]
    fn newest_change_takes_the_latest_stamp_over_every_role() {
        let mut footprint = footprint_of("MATCH (n:Person)-[:KNOWS]->(m) WHERE n.age > 1 RETURN m");
        footprint.prop_keys.push(PropKeyId::from_raw(9));
        // Person, KNOWS and age are each their dictionary's first id.
        let mut table = TokenChanges::default();
        table.labels.stamp([0], 3);
        table.rel_types.stamp([0], 7);
        table.keys.stamp([0], 5);
        // The pushed key's stamp is the newest over every role.
        table.keys.stamp([9], 11);
        assert_eq!(footprint.newest_change(&table), 11);
        // No token ever changed: zero, the table's "never" generation.
        assert_eq!(footprint.newest_change(&TokenChanges::default()), 0);
        assert_eq!(
            PlanFootprint::default().newest_change(&table),
            0,
            "an empty footprint has no change to report"
        );
    }

    /// A recorded count that doubled — either direction — is past the
    /// threshold; a smaller move, and an equal count, are not. `Rows`
    /// answers 12 for a label and 4 for a type.
    #[test]
    fn drift_past_threshold_is_the_two_times_ratio() {
        let labels = |planned: u64| PlanFootprint {
            labels: vec![(LabelId::from_raw(0), Some(planned))],
            ..PlanFootprint::default()
        };
        assert!(labels(6).drift_past_threshold(&Rows), "12/6 = 2.0");
        assert!(labels(24).drift_past_threshold(&Rows), "24/12 = 2.0");
        assert!(!labels(7).drift_past_threshold(&Rows), "12/7 < 2.0");
        assert!(!labels(12).drift_past_threshold(&Rows), "no move");
        assert!(
            labels(0).drift_past_threshold(&Rows),
            "zero to twelve is an infinite ratio"
        );
        // Zero to zero is no move (the same predicate over an empty store).
        struct Empty;
        impl PatternStats for Empty {
            fn label_rows(&self, _label: &NamedToken<LabelId>) -> Option<u64> {
                Some(0)
            }
            fn equality_rows(
                &self,
                _label: &NamedToken<LabelId>,
                _property: &NamedToken<PropKeyId>,
                _value: &Expr,
            ) -> Option<u64> {
                None
            }
            fn contains_rows(
                &self,
                _label: &NamedToken<LabelId>,
                _property: &NamedToken<PropKeyId>,
                _needle: &Expr,
            ) -> Option<ContainsCount> {
                None
            }
            fn rel_type_rows(&self, _rel_type: &NamedToken<RelTypeId>) -> Option<u64> {
                Some(0)
            }
        }
        assert!(
            !PlanFootprint {
                labels: vec![(LabelId::from_raw(0), Some(0))],
                ..PlanFootprint::default()
            }
            .drift_past_threshold(&Empty),
            "zero to zero did not move"
        );
        // A type's count (4) drifts on its own role's number.
        let rel_types = |planned: u64| PlanFootprint {
            rel_types: vec![(RelTypeId::from_raw(1), Some(planned))],
            ..PlanFootprint::default()
        };
        assert!(rel_types(2).drift_past_threshold(&Rows));
        assert!(!rel_types(3).drift_past_threshold(&Rows));
        // A count the stats source declines on either side is never read
        // as drift.
        assert!(!PlanFootprint {
            labels: vec![(LabelId::from_raw(0), None)],
            ..PlanFootprint::default()
        }
        .drift_past_threshold(&Rows));
    }

    /// ADR-0687 decision 5: the footprint records the equality and range
    /// seek cardinalities the plan's endpoint pricing read — one record per
    /// winning consult, and none for a pattern with neither.
    #[test]
    fn equality_and_range_seek_counts_are_recorded() {
        let stats = Counts {
            label: 10,
            equality: 3,
            range: 2,
        };
        let planned = |cypher: &str| {
            footprint_with(&stats, cypher)
                .seeks
                .iter()
                .map(|seek| seek.planned)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            planned("MATCH (n:Person {age: 1}) RETURN n"),
            vec![3],
            "the equality point read's count"
        );
        assert_eq!(
            planned("MATCH (n:Person) WHERE n.age > 1 RETURN n"),
            vec![2],
            "the range window's count"
        );
        assert!(
            planned("MATCH (n:Person) RETURN n").is_empty(),
            "no seek predicate, no seek number"
        );
    }

    /// A complete key is priced at its joint count, but the footprint
    /// records the winning posting's own count — the number a live re-read
    /// of that posting returns — so an unchanged store never reads as
    /// drift (ADR-1012).
    #[test]
    fn a_complete_keys_footprint_records_the_posting_not_the_joint_count() {
        let stats = Counts {
            label: 100,
            equality: 20,
            range: 2,
        };
        let plan = plan_with(&stats, "MATCH (n:Person {age: 1, city: 2}) RETURN n");
        let footprint = plan_footprint(&plan, &stats);
        assert_eq!(footprint.seeks.len(), 1);
        assert_eq!(
            footprint.seeks[0].planned, 20,
            "the tightest posting's count, not the backed-off joint"
        );
        assert!(
            !footprint.drift_past_threshold(&stats),
            "an unchanged store is no drift"
        );
    }

    /// A seek count that moved past the threshold is drift; a smaller move
    /// is not — each recorded seek re-reads its own consult live.
    #[test]
    fn seek_drift_compares_against_the_same_consult() {
        let recorded = Counts {
            label: 10,
            equality: 3,
            range: 2,
        };
        let plan = plan_with(&recorded, "MATCH (n:Person {age: 1}) RETURN n");
        let footprint = plan_footprint(&plan, &recorded);
        assert_eq!(footprint.seeks.len(), 1);
        assert_eq!(footprint.seeks[0].planned, 3);
        let doubled = Counts {
            label: 10,
            equality: 6,
            range: 2,
        };
        assert!(
            footprint.drift_past_threshold(&doubled),
            "3 -> 6 crosses the threshold"
        );
        let small = Counts {
            label: 10,
            equality: 4,
            range: 2,
        };
        assert!(
            !footprint.drift_past_threshold(&small),
            "3 -> 4 stays inside"
        );
    }

    /// A stats source that declines a count records no number rather than
    /// a fabricated zero.
    #[test]
    fn a_declined_count_is_recorded_as_absent() {
        struct Declines;
        impl PatternStats for Declines {
            fn label_rows(&self, _label: &NamedToken<LabelId>) -> Option<u64> {
                None
            }
            fn equality_rows(
                &self,
                _label: &NamedToken<LabelId>,
                _property: &NamedToken<PropKeyId>,
                _value: &Expr,
            ) -> Option<u64> {
                None
            }
            fn contains_rows(
                &self,
                _label: &NamedToken<LabelId>,
                _property: &NamedToken<PropKeyId>,
                _needle: &Expr,
            ) -> Option<ContainsCount> {
                None
            }
            fn rel_type_rows(&self, _rel_type: &NamedToken<RelTypeId>) -> Option<u64> {
                None
            }
        }
        let query = relate_front::parse_and_lower("MATCH (n:Person) RETURN n").unwrap();
        let plan =
            relate_planner::plan_with_tokens(query, &mut |_| false, &Declines, &Interned).unwrap();
        assert_eq!(
            plan_footprint(&plan, &Declines).labels,
            vec![(LabelId::from_raw(0), None)]
        );
    }
}
