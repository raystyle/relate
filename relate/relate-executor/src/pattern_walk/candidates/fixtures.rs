//! The candidates funnel's shared test fixtures: the node seeding, the
//! pattern builders, and the funnel wrappers both suites in this tier
//! build their subjects from — `tests` (LABS-803's funnel pins,
//! LABS-1083's disjunction pins) and `mixed_base_tests` (REL8-2704's
//! mixed-base pins) — one spelling each, never a per-suite copy (the
//! `plan_node/fixtures.rs` + `graph::test_support` shared-kit
//! precedent). The fold shapes come from the workspace kit
//! (`relate_test_support::fold_shapes`), re-exported so both suites
//! read the bridge from here.

use std::collections::BTreeMap;

use relate_core::{NodeId, Value};
use relate_ir::{Expr, LabelExpr, NodePattern};
use relate_names::SmallName;
use relate_test_support::fold_shapes::and_beside;

use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::node_candidates;

/// The fold-shape builders the fixture kit sits on — re-exported for
/// both suites, the `plan_node/fixtures.rs` bridge precedent.
pub(super) use relate_test_support::fold_shapes::{comparison, or_expr, or_node};

/// One node with `labels` and the name/age pair the fixtures filter on —
/// the fixture shape every test here reads, built through the graph's
/// own seeding primitive ([`labelled_node_with`]) so the funnel suite
/// adds only its property pair, never a second `create_node` body.
/// Callers batch their fixture nodes inside one `begin_write`/`commit_write`
/// pair.
pub(super) fn labeled_node(g: &Graph, labels: &[&str], name: &str, age: i64) -> NodeId {
    crate::graph::test_support::labelled_node_with(
        g,
        labels,
        BTreeMap::from([
            ("name".into(), Value::String(name.into())),
            ("age".into(), Value::Int(age)),
        ]),
    )
}

/// The pattern every funnel test reads: `labels` as a static conjunction
/// (the planner's `add_labels` shape, what every plain
/// `MATCH (n:A:B {…})` carries) plus an optional literal property map —
/// the expression built through the canonical
/// [`LabelExpr::conjunction_of`] arity policy (one name the `Label`,
/// more the flat chain, none `None`: no requirement).
pub(super) fn pattern(
    variable: &str,
    labels: &[&str],
    props: Option<&[(&str, Value)]>,
) -> NodePattern {
    NodePattern {
        variable: Some(SmallName::from_name(variable)),
        labels: labels
            .iter()
            .map(|l| (SmallName::from_name(l), Default::default()))
            .collect(),
        label_expr: LabelExpr::conjunction_of(labels.iter().map(|l| SmallName::from_name(l))),
        properties: props.map(|entries| {
            Expr::Map(
                entries
                    .iter()
                    .map(|(k, v)| ((*k).into(), Expr::RuntimeValue(v.clone())))
                    .collect(),
            )
        }),
        prop_keys: Vec::new(),
        where_clause: None,
        force_scan: false,
    }
}

/// The `!Symbol` negation leaf — the one spelling the mixed-base
/// subject composes beside its `Cell` base and the bare-negation
/// shape carries alone.
pub(super) fn not_symbol() -> LabelExpr {
    LabelExpr::Not(Box::new(LabelExpr::Label("Symbol".into())))
}

/// The mixed-base subject — `(:Cell&!Symbol)`: the `Cell` base beside
/// the negation leaf, the shape REL8-2704's suite pins, built through
/// [`and_beside_pattern`] so the subject has one spelling.
pub(super) fn cell_without_symbol(variable: &str) -> NodePattern {
    and_beside_pattern(variable, &["Cell"], not_symbol())
}

/// The `And`-spine-beside-base shape, the one base-carrying builder
/// the fold and negation suites share: the pattern's own conjunction
/// `base` carried beside one residual arm — `And([C, Or([A, B])])`
/// (`MATCH (p:C) WHERE p:A OR p:B` after the rewrite) or
/// `And([Cell, Not(Symbol)])` (`(n:Cell&!Symbol)` after the
/// lowering's positive-base derivation) — with `np.labels` the base.
pub(super) fn and_beside_pattern(variable: &str, base: &[&str], beside: LabelExpr) -> NodePattern {
    NodePattern {
        variable: Some(SmallName::from_name(variable)),
        labels: base
            .iter()
            .map(|l| (SmallName::from_name(l), Default::default()))
            .collect(),
        label_expr: Some(and_beside(base, beside)),
        properties: None,
        prop_keys: Vec::new(),
        where_clause: None,
        force_scan: false,
    }
}

/// The candidates the funnel answers for one pattern over `g`: the
/// unbound variable's seek strategy and scan tail, no residual
/// conjuncts — the shape every label-only and label+property MATCH
/// takes first.
pub(super) fn candidates(g: &Graph, np: &NodePattern) -> Vec<NodeId> {
    node_candidates(&ExecGraph::read(g), np, &Row::new(), &BTreeMap::new(), &[]).unwrap()
}

/// The funnel's answer for one pattern with residual conjuncts — the
/// seek strategy a row-bound predicate drives.
pub(super) fn candidates_with(g: &Graph, np: &NodePattern, conjuncts: &[Expr]) -> Vec<NodeId> {
    node_candidates(
        &ExecGraph::read(g),
        np,
        &Row::new(),
        &BTreeMap::new(),
        conjuncts,
    )
    .unwrap()
}
