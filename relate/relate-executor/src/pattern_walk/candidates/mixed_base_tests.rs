//! REL8-2704's mixed-base pins (ADR-0795): a pattern label expression's
//! positive base keys the indexed seek as a served superset and the
//! residual filters per candidate. The exact-set pin — that a mixed
//! base's scan answers no count a capped caller may trust — lives in
//! the model's own classification table (`relate-ir`'s
//! `ast/pattern_test`), the one table every shape's classification
//! and exactness read.

use std::collections::BTreeMap;

use relate_ir::{BinaryOp, Expr, NodePattern};
use relate_names::SmallName;

use crate::graph::{test_support, Graph};
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::fixtures::{
    candidates_with, cell_without_symbol, comparison, labeled_node, not_symbol, or_node,
};
use super::seek::ServedIds;

/// REL8-2704: a mixed label expression's positive base keys the seek —
/// `Cell&!Symbol` with `n.age = 7` serves from the `(:Cell,age)` postings
/// tagged [`ServedIds::Superset`]: the funnel's answer is the keyed
/// population (the Symbol member included — the negation is the
/// per-candidate check's, never the serve's), the other-valued and
/// other-label decoys stay out, and the serve reads exactly what it
/// returns, never the label scan's population.
#[test]
fn a_mixed_base_serves_its_keyed_seek_as_a_superset() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let cell = labeled_node(&g, &["Cell"], "c", 7);
    let symbol = labeled_node(&g, &["Cell", "Symbol"], "s", 7);
    let _other_value = labeled_node(&g, &["Cell"], "c2", 8);
    let _symbol_only = labeled_node(&g, &["Symbol"], "s2", 7);
    g.commit_write();
    test_support::range_index(&g, "Cell", "age");

    // `MATCH (n:Cell&!Symbol)` — the base beside the negation leaf.
    let np = cell_without_symbol("n");
    let eq = comparison("n", "age", BinaryOp::Eq, Expr::Int(7));
    let view = ExecGraph::read(&g);
    let seek = super::leaf_seek(
        &SmallName::from_name("n"),
        &eq,
        &view,
        &Row::new(),
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(
        matches!(
            seek.serve(&view, &["Cell".to_string()], None),
            Some(ServedIds::Superset(_))
        ),
        "the keyed serve is classified a superset, never exact"
    );

    let _ = crate::ctx::take_node_reads();
    let ids = candidates_with(&g, &np, &[eq]);
    let mut expected = vec![cell, symbol];
    expected.sort_unstable();
    assert_eq!(
        ids, expected,
        "the keyed (:Cell,age) population, the Symbol member included"
    );
    assert_eq!(
        crate::ctx::take_node_reads(),
        2,
        "a serve reads what it returns, never the scan's population"
    );
}

/// The per-candidate check stays the exactness net: `node_ok` evaluates
/// the complete expression — the funnel's served Symbol member (a Cell
/// that is also a Symbol) fails it, the plain Cell member passes — so
/// the superset the seek returns narrows to the pattern's matches at
/// the walk, never inside the serve.
#[test]
fn the_served_supersets_negation_filters_per_candidate() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let cell = labeled_node(&g, &["Cell"], "c", 7);
    let symbol = labeled_node(&g, &["Cell", "Symbol"], "s", 7);
    g.commit_write();

    // `MATCH (n:Cell&!Symbol)` — the base beside the negation leaf.
    let np = cell_without_symbol("n");
    let view = ExecGraph::read(&g);
    let ok = |id| {
        crate::exec::candidates::node_ok(&view, id, &np, &Row::new(), &BTreeMap::new()).unwrap()
    };
    assert!(ok(cell));
    assert!(
        !ok(symbol),
        "the negation evaluates per candidate, never serves"
    );
}

/// The label-less shapes keep their own answers: a bare `!Symbol` (no
/// positive base to key a seek on — even with the negated label itself
/// indexed) declines every indexed seek and the all-nodes tail answers
/// with the whole store, and a bare `A|B` keeps the per-arm union
/// serve — each disjunct's keyed match once, never a base-keyed
/// superset.
#[test]
fn bare_negation_and_bare_disjunction_keep_their_seek_answers() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let a = labeled_node(&g, &["A"], "a", 7);
    let b = labeled_node(&g, &["B"], "b", 7);
    let both = labeled_node(&g, &["A", "B"], "ab", 7);
    let _symbol = labeled_node(&g, &["Symbol"], "s", 7);
    let _plain = labeled_node(&g, &[], "p", 7);
    g.commit_write();
    test_support::range_index(&g, "A", "age");
    test_support::range_index(&g, "B", "age");
    test_support::range_index(&g, "Symbol", "age");

    let eq = || comparison("n", "age", BinaryOp::Eq, Expr::Int(7));
    let mut either = vec![a, b, both];
    either.sort_unstable();
    assert_eq!(
        candidates_with(&g, &or_node(Some("n"), &["A", "B"]), &[eq()]),
        either,
        "A|B: the per-arm union serve, each disjunct's keyed match once"
    );

    let mut not = NodePattern::anonymous();
    not.variable = Some(SmallName::from_name("n"));
    not.label_expr = Some(not_symbol());
    let _ = crate::ctx::take_node_reads();
    let ids = candidates_with(&g, &not, &[eq()]);
    assert_eq!(
        ids.len(),
        5,
        "no base keys a seek: the all-nodes tail answers the whole store"
    );
    assert_eq!(crate::ctx::take_node_reads(), 5);
}
