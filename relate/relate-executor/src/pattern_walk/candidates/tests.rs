//! LABS-803's candidate-selection pins: the funnel shapes that read the
//! ascending id-list algebra — the served folds and exactness
//! compositions, multi-label patterns, label+filter combinations, and
//! the served-superset narrowing's binary-search membership against the
//! label answer — plus LABS-1083's label-disjunction union arm. The
//! algebra's own two-pointer merges live one tier
//! down beside their code (`overlay/idlists.rs`), with their direct
//! tests there.

use std::collections::BTreeMap;

use relate_core::{NodeId, Result, Value};
use relate_ir::{BinaryOp, Expr, LabelExpr, NodePattern};
use relate_names::SmallName;

use crate::graph::{test_support, Graph};
use crate::overlay::{intersect_ids, union_ids, ExecGraph};
use crate::row::Row;

use super::fixtures::{
    and_beside_pattern, candidates, candidates_with, comparison, labeled_node, or_expr, or_node,
    pattern,
};
use super::seek::ServedIds;
use super::{node_candidates, node_candidates_capped, point_candidates_capped, Capped};

/// The both-label population's Alice property map — the narrowing
/// fixture's one filter.
fn alice_props() -> Result<BTreeMap<String, Value>> {
    Ok(BTreeMap::from([(
        "name".into(),
        Value::String("Alice".into()),
    )]))
}

/// The Boolean composite keeps its exactness tag only when both arms are
/// exact — one superset arm keeps the composite a superset — and folds
/// the ids through the merge the op selects.
#[test]
fn folded_composes_exactness_and_ids() {
    assert!(matches!(
        ServedIds::Exact(vec![1, 3]).folded(ServedIds::Exact(vec![1, 2]), union_ids),
        ServedIds::Exact(_)
    ));
    assert!(matches!(
        ServedIds::Exact(vec![1, 3]).folded(ServedIds::Superset(vec![3, 4]), intersect_ids),
        ServedIds::Superset(_)
    ));
    assert_eq!(
        ServedIds::Exact(vec![1, 3])
            .folded(ServedIds::Exact(vec![3, 4]), union_ids)
            .into_ids(),
        vec![1, 3, 4]
    );
    assert_eq!(
        ServedIds::Superset(vec![1, 3])
            .folded(ServedIds::Superset(vec![3, 4]), intersect_ids)
            .into_ids(),
        vec![3]
    );
}

/// The served-superset narrowing probes the label/property answer by
/// binary search on its ascending list — every member of the superset
/// the answer does not carry is dropped (LABS-803: the membership test
/// iterates the label id list, no hash set).
#[test]
fn narrowed_probes_the_label_answer_by_binary_search() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let bob = labeled_node(&g, &["Person", "Employee"], "Bob", 40);
    let alice = labeled_node(&g, &["Person", "Employee"], "Alice", 30);
    let _carol = labeled_node(&g, &["Person"], "Carol", 50);
    g.commit_write();
    let labels: Vec<String> = vec!["Person".into(), "Employee".into()];

    // The whole both-label population, in the ascending order a serve
    // answers: narrowing by Alice's name keeps only her id out of the
    // served superset.
    let narrowed =
        ServedIds::Superset(vec![bob, alice]).narrowed(&ExecGraph::read(&g), &labels, alice_props);
    assert_eq!(narrowed.unwrap(), vec![alice]);

    // A superset member the label answer does not carry is dropped; an
    // empty superset narrows to nothing.
    g.begin_write().unwrap();
    let stranger = labeled_node(&g, &["Outsider"], "Dan", 60);
    g.commit_write();
    let narrowed = ServedIds::Superset(vec![alice, stranger]).narrowed(
        &ExecGraph::read(&g),
        &labels,
        alice_props,
    );
    assert_eq!(narrowed.unwrap(), vec![alice]);
    let narrowed =
        ServedIds::Superset(Vec::new()).narrowed(&ExecGraph::read(&g), &labels, alice_props);
    assert!(narrowed.unwrap().is_empty());

    // An exact serve answers as served — the property map is never even
    // evaluated (the lazy contract the narrowing gate keeps).
    let unchanged = ServedIds::Exact(vec![bob]).narrowed(
        &ExecGraph::read(&g),
        &labels,
        || -> Result<BTreeMap<String, Value>> {
            panic!("an exact serve never evaluates the property map")
        },
    );
    assert_eq!(unchanged.unwrap(), vec![bob]);
}

/// A multi-label pattern's candidates are exactly the nodes carrying
/// every label — the single-label and unlabeled decoys stay out.
#[test]
fn multi_label_patterns_intersect_their_labels() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let both = labeled_node(&g, &["Person", "Employee"], "Bob", 40);
    let triple = labeled_node(&g, &["Person", "Employee", "Manager"], "Dilbert", 45);
    let _person_only = labeled_node(&g, &["Person"], "Alice", 30);
    let _employee_only = labeled_node(&g, &["Employee"], "Carol", 50);
    let _plain = labeled_node(&g, &[], "Dan", 60);
    g.commit_write();

    let ids = candidates(&g, &pattern("p", &["Person", "Employee"], None));
    let mut expected = vec![both, triple];
    expected.sort_unstable();
    assert_eq!(ids, expected);
}

/// A label+filter combination narrows the multi-label population to the
/// property map's exact matches.
#[test]
fn label_and_property_filters_narrow_together() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let bob = labeled_node(&g, &["Person", "Employee"], "Bob", 40);
    let _other_bob = labeled_node(&g, &["Person"], "Bob", 40);
    let _dilbert = labeled_node(&g, &["Person", "Employee"], "Dilbert", 45);
    g.commit_write();

    let ids = candidates(
        &g,
        &pattern(
            "p",
            &["Person", "Employee"],
            Some(&[("name", Value::String("Bob".into()))]),
        ),
    );
    assert_eq!(ids, vec![bob]);
}

/// `n` nodes labeled `Person` sharing one property value, in one write.
fn same_name(g: &Graph, n: usize) -> Vec<NodeId> {
    g.begin_write().unwrap();
    let ids = (0..n)
        .map(|i| labeled_node(g, &["Person"], "Bob", i as i64))
        .collect();
    g.commit_write();
    ids
}

/// The capped funnel answers the complete list up to its cap and `Over`
/// from one match past it.
#[test]
fn a_capped_funnel_is_complete_at_the_cap_and_over_past_it() {
    let g = Graph::default();
    let np = pattern(
        "p",
        &["Person"],
        Some(&[("name", Value::String("Bob".into()))]),
    );
    let capped = |g: &Graph, cap| {
        node_candidates_capped(
            &ExecGraph::read(g),
            &np,
            &Row::new(),
            &BTreeMap::new(),
            &[],
            cap,
        )
        .unwrap()
    };
    let mut ids = same_name(&g, 4);
    ids.sort_unstable();
    assert!(matches!(capped(&g, 4), Some(Capped::Within(got)) if got == ids));
    assert!(matches!(capped(&g, 3), Some(Capped::Over)));
    assert!(matches!(capped(&g, 0), Some(Capped::Over)));
    assert_eq!(candidates(&g, &np), ids);
}

/// A point-only ask is answered only by a point seek: with no seek serving
/// the variable the ask declines, and no scan runs, where the plain ask
/// scans.
#[test]
fn a_point_only_funnel_declines_the_scan() {
    let g = Graph::default();
    same_name(&g, 5);
    let np = pattern("p", &["Person"], None);
    let _ = crate::ctx::take_node_reads();
    let ask = point_candidates_capped(
        &ExecGraph::read(&g),
        &np,
        &Row::new(),
        &BTreeMap::new(),
        &[],
        100,
    )
    .unwrap();
    assert!(ask.is_none());
    assert_eq!(crate::ctx::take_node_reads(), 0);
    assert!(matches!(
        node_candidates_capped(
            &ExecGraph::read(&g),
            &np,
            &Row::new(),
            &BTreeMap::new(),
            &[],
            100
        )
        .unwrap(),
        Some(Capped::Within(ids)) if ids.len() == 5
    ));
}

/// The scan stops at the first match past the cap: the node reads the
/// funnel counts stay at `cap + 1` where the uncapped funnel reads every
/// match.
#[test]
fn a_capped_funnel_stops_scanning_past_the_cap() {
    let g = Graph::default();
    same_name(&g, 200);
    let np = pattern(
        "p",
        &["Person"],
        Some(&[("name", Value::String("Bob".into()))]),
    );
    let _ = crate::ctx::take_node_reads();
    let capped = node_candidates_capped(
        &ExecGraph::read(&g),
        &np,
        &Row::new(),
        &BTreeMap::new(),
        &[],
        16,
    )
    .unwrap();
    assert!(matches!(capped, Some(Capped::Over)));
    assert_eq!(crate::ctx::take_node_reads(), 17);
    assert_eq!(candidates(&g, &np).len(), 200);
    assert_eq!(crate::ctx::take_node_reads(), 200);
}

/// The point ask over `p.name = <value>` / `IN <values>` (a WHERE-form
/// conjunct), capped at `cap`, on `view` — the shortest route's endpoint
/// ask for a non-unique property.
fn point_where(
    view: &ExecGraph<'_>,
    np: &NodePattern,
    bound: Expr,
    op: BinaryOp,
    cap: usize,
) -> Option<Capped> {
    point_candidates_capped(
        view,
        np,
        &Row::new(),
        &BTreeMap::new(),
        &[comparison("p", "name", op, bound)],
        cap,
    )
    .unwrap()
}

fn bob() -> Expr {
    Expr::RuntimeValue(Value::String("Bob".into()))
}

/// REL8-1799: a non-unique property `=` point seek stops its posting
/// read at `cap + 1` matches — the node reads stay at `cap + 1` where
/// the complete posting list is `n` — and still answers the complete
/// list at or under the cap, from the lazy postings and from a declared
/// RANGE index alike.
#[test]
fn a_capped_point_ask_stops_reading_postings_past_the_cap() {
    for declared in [false, true] {
        let g = Graph::default();
        let mut ids = same_name(&g, 200);
        ids.sort_unstable();
        if declared {
            test_support::range_index(&g, "Person", "name");
        }
        let np = pattern("p", &["Person"], None);
        let view = ExecGraph::read(&g);
        let _ = crate::ctx::take_node_reads();
        assert!(
            matches!(
                point_where(&view, &np, bob(), BinaryOp::Eq, 16),
                Some(Capped::Over)
            ),
            "declared={declared}"
        );
        assert_eq!(crate::ctx::take_node_reads(), 17, "declared={declared}");
        assert!(matches!(
            point_where(&view, &np, bob(), BinaryOp::Eq, 200),
            Some(Capped::Within(got)) if got == ids
        ));
    }
}

/// An `IN` list unions its values' matches (deduplicated) under the cap,
/// and a write overlay answers in full so a scratch node counts.
#[test]
fn a_capped_point_ask_unions_in_values_and_sees_the_overlay() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let a = labeled_node(&g, &["Person"], "Al", 1);
    let b = labeled_node(&g, &["Person"], "Bob", 2);
    let _c = labeled_node(&g, &["Person"], "Cy", 3);
    g.commit_write();
    let np = pattern("p", &["Person"], None);
    let list = Expr::RuntimeValue(Value::List(
        vec![
            Value::String("Al".into()),
            Value::String("Bob".into()),
            Value::String("Al".into()),
        ]
        .into(),
    ));
    let view = ExecGraph::read(&g);
    let mut want = vec![a, b];
    want.sort_unstable();
    assert!(matches!(
        point_where(&view, &np, list.clone(), BinaryOp::In, 2),
        Some(Capped::Within(got)) if got == want
    ));
    assert!(matches!(
        point_where(&view, &np, list.clone(), BinaryOp::In, 1),
        Some(Capped::Over)
    ));
    let scratch = crate::exec::test_support::write_scratch(&g);
    let write_view = ExecGraph::write(&g, &scratch);
    write_view
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([("name".into(), Value::String("Al".into()))]),
        )
        .unwrap();
    assert!(matches!(
        point_where(&write_view, &np, list.clone(), BinaryOp::In, 2),
        Some(Capped::Over)
    ));
    assert!(matches!(
        point_where(&write_view, &np, list, BinaryOp::In, 3),
        Some(Capped::Within(got)) if got.len() == 3
    ));
}

/// A pattern property map re-narrows the served ids, so the point ask
/// serves it in full: the capped answer is still exact either side of
/// the cap, never a truncated subset read as complete.
#[test]
fn a_point_ask_with_a_pattern_map_serves_in_full() {
    let g = Graph::default();
    same_name(&g, 20);
    let np = pattern(
        "p",
        &["Person"],
        Some(&[("name", Value::String("Bob".into()))]),
    );
    let view = ExecGraph::read(&g);
    assert!(matches!(
        point_where(&view, &np, bob(), BinaryOp::Eq, 20),
        Some(Capped::Within(got)) if got.len() == 20
    ));
    assert!(matches!(
        point_where(&view, &np, bob(), BinaryOp::Eq, 19),
        Some(Capped::Over)
    ));
}

/// LABS-1083: a static label disjunction with a keyed equality predicate
/// serves as the union of the per-label keyed postings — every disjunct
/// label's index consulted, the ids deduplicated so a node carrying BOTH
/// labels yields ONE candidate (the `Or` predicate yields each node
/// once), and the single-label decoys and other-valued rows stay out.
#[test]
fn label_disjunction_seeks_as_the_deduplicated_union_of_per_label_postings() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let model = labeled_node(&g, &["Model"], "m", 7);
    let source = labeled_node(&g, &["Source"], "s", 7);
    let both = labeled_node(&g, &["Model", "Source"], "b", 7);
    let _other_model = labeled_node(&g, &["Model"], "m2", 8);
    let _other_label = labeled_node(&g, &["Other"], "o", 7);
    g.commit_write();
    test_support::range_index(&g, "Model", "age");
    test_support::range_index(&g, "Source", "age");

    let ids = candidates_with(
        &g,
        &or_node(Some("p"), &["Model", "Source"]),
        &[comparison("p", "age", BinaryOp::Eq, Expr::Int(7))],
    );
    let mut expected = vec![model, source, both];
    expected.sort_unstable();
    assert_eq!(
        ids, expected,
        "each disjunct's match once, the both-labels node exactly once"
    );
}

/// LABS-1083's nested-composition shared fixture: the `C`-and-disjunct
/// members (`ca`, `cb`), the `C`-alone member, and the `C`-less
/// `A&B` decoy — the four nodes both nesting tests seed inside their
/// own write, each test adding its own extra decoy beside them.
fn nested_disjunction_members(g: &Graph) -> (NodeId, NodeId, NodeId) {
    let ca = labeled_node(g, &["C", "A"], "ca", 7);
    let cb = labeled_node(g, &["C", "B"], "cb", 7);
    let c_only = labeled_node(g, &["C"], "c", 7);
    let _ab = labeled_node(g, &["A", "B"], "ab", 7);
    (ca, cb, c_only)
}

/// LABS-1083's nested composition: `And([C, Or([A, B])])` — every arm is
/// the shared conjunction plus one disjunct, each a static conjunction
/// the keyed arm serves; the union keeps the nodes carrying `C` and
/// either disjunct, once each, and drops the `C`-less and disjunct-less
/// decoys the per-arm re-check filters.
#[test]
fn nested_disjunction_seeks_per_arm_conjunctions() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let (ca, cb, _c_only) = nested_disjunction_members(&g);
    let _other_value = labeled_node(&g, &["C", "A"], "ca2", 8);
    g.commit_write();
    test_support::range_index(&g, "A", "age");
    test_support::range_index(&g, "B", "age");

    let ids = candidates_with(
        &g,
        &and_beside_pattern("p", &["C"], or_expr(&["A", "B"])),
        &[comparison("p", "age", BinaryOp::Eq, Expr::Int(7))],
    );
    let mut expected = vec![ca, cb];
    expected.sort_unstable();
    assert_eq!(ids, expected);
}

/// A disjunct label with no declared index still serves its arm — from
/// the lazy equality postings (ADR-0614): the OR-union's every-arm-
/// served rule holds without DDL, so the union answers the arms' keyed
/// candidates (each arm once, the decoys out) instead of falling to the
/// whole-store scan the pre-ADR-0614 decline took.
#[test]
fn an_undeclared_disjunct_arm_serves_from_the_lazy_postings() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let model = labeled_node(&g, &["Model"], "m", 7);
    let source = labeled_node(&g, &["Source"], "s", 7);
    let _other_label = labeled_node(&g, &["Other"], "o", 7);
    g.commit_write();
    // Only :Model(age) carries a declared index; the :Source arm serves
    // from the lazy postings.
    test_support::range_index(&g, "Model", "age");

    let ids = candidates_with(
        &g,
        &or_node(Some("p"), &["Model", "Source"]),
        &[comparison("p", "age", BinaryOp::Eq, Expr::Int(7))],
    );
    let mut expected = vec![model, source];
    expected.sort_unstable();
    assert_eq!(ids, expected);
}

/// A disjunct arm whose seek the postings cannot serve — a comparison
/// window, not an equality — still declines the whole union (the
/// OR-union pass's every-arm-served rule): the funnel falls to the scan
/// tail, whose answer is every node id — the label expression and the
/// predicate are re-applied per candidate by the walk, so the decline
/// keeps the answer, only the seek is lost.
#[test]
fn an_unservable_disjunct_arm_declines_to_the_scan_tail() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let model = labeled_node(&g, &["Model"], "m", 7);
    let source = labeled_node(&g, &["Source"], "s", 7);
    let _other_label = labeled_node(&g, &["Other"], "o", 7);
    g.commit_write();
    // Only :Model(age) carries an index: the :Source arm's window cannot
    // serve — the lazy postings answer equalities, not comparisons.
    test_support::range_index(&g, "Model", "age");

    let ids = candidates_with(
        &g,
        &or_node(Some("p"), &["Model", "Source"]),
        &[comparison("p", "age", BinaryOp::Gt, Expr::Int(6))],
    );
    // The scan tail streams the deduplicated union of the disjunct label
    // scans (`:Model` and `:Source`), skipping unrelated labels (`:Other`).
    let mut expected = vec![model, source];
    expected.sort_unstable();
    assert_eq!(ids, expected);
}

/// LABS-1083 review (the folded-map repro shape): a seek-const equality
/// folds into the pattern's own property map, so the residual carries no
/// `Seek` — the scan tail must serve the map's equalities per arm, the
/// per-arm analogue of the single-label path's one `lookup_nodes` call:
/// each arm's `(label, property)` index consulted with the map's value,
/// the answers deduplicated (the both-labels node once), the other-valued
/// and other-label decoys out. Without the per-arm indexes the same arms
/// answer through their label scans inside the lookup — the single-label
/// path's own decline — with the same ids.
#[test]
fn the_folded_map_equality_serves_per_arm() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let model = labeled_node(&g, &["Model"], "m", 7);
    let source = labeled_node(&g, &["Source"], "s", 7);
    let both = labeled_node(&g, &["Model", "Source"], "b", 7);
    let _other_model = labeled_node(&g, &["Model"], "m2", 8);
    let _other_label = labeled_node(&g, &["Other"], "o", 7);
    g.commit_write();
    test_support::range_index(&g, "Model", "age");
    test_support::range_index(&g, "Source", "age");

    let mut folded = or_node(Some("p"), &["Model", "Source"]);
    folded.properties = Some(Expr::Map(vec![(
        "age".to_string(),
        Expr::RuntimeValue(Value::Int(7)),
    )]));
    let ids = candidates(&g, &folded);
    let mut expected = vec![model, source, both];
    expected.sort_unstable();
    assert_eq!(
        ids, expected,
        "each arm's keyed match once, the both-labels node exactly once"
    );

    // The same shape over a store without the indexes: each arm's lookup
    // falls to that arm's label scan inside `lookup_nodes`, the
    // single-label path's decline — the same answer.
    let bare = Graph::default();
    bare.begin_write().unwrap();
    let model = labeled_node(&bare, &["Model"], "m", 7);
    let source = labeled_node(&bare, &["Source"], "s", 7);
    let both = labeled_node(&bare, &["Model", "Source"], "b", 7);
    let _other_model = labeled_node(&bare, &["Model"], "m2", 8);
    let _other_label = labeled_node(&bare, &["Other"], "o", 7);
    bare.commit_write();
    let ids = candidates(&bare, &folded);
    let mut expected = vec![model, source, both];
    expected.sort_unstable();
    assert_eq!(ids, expected, "the per-arm label scans answer the same ids");
}

/// LABS-1083 review (the unserved-union fallback): `And([C, Or([A, B])])`
/// with no residual predicate and no property map — the shape
/// `MATCH (p:C) WHERE p:A OR p:B` carries after the fold — scans the
/// conjunction base (the pre-fold `:C` label scan), never every node id:
/// the candidates are the `:C` population, the `Or` arms left to the
/// per-candidate check, and the `C`-less decoys stay out.
#[test]
fn an_unserved_disjunction_scans_the_conjunction_base() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let (ca, cb, c_only) = nested_disjunction_members(&g);
    let _other = labeled_node(&g, &["Other"], "o", 7);
    g.commit_write();

    let ids = candidates(&g, &and_beside_pattern("p", &["C"], or_expr(&["A", "B"])));
    let mut expected = vec![ca, cb, c_only];
    expected.sort_unstable();
    assert_eq!(
        ids, expected,
        "the :C label scan's population, not the store's every node id"
    );
}

/// A bare `Or` without equalities streams the deduplicated per-label union
/// (`CandidateStream::LabelUnion`) instead of falling back to an all-nodes
/// scan: only nodes carrying `:Model` or `:Source` are emitted, dual-labeled
/// nodes appear once, and unrelated labels (`:Other`) are skipped.
#[test]
fn a_bare_disjunction_without_equalities_streams_deduplicated_label_union() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let model = labeled_node(&g, &["Model"], "m", 7);
    let source = labeled_node(&g, &["Source"], "s", 7);
    let both = labeled_node(&g, &["Model", "Source"], "b", 7);
    let _other = labeled_node(&g, &["Other"], "o", 7);
    g.commit_write();

    let ids = candidates(&g, &or_node(Some("p"), &["Model", "Source"]));
    let mut expected = vec![model, source, both];
    expected.sort_unstable();
    assert_eq!(ids, expected);
}

/// The pair-bound probe is bounded for every scan-served endpoint shape
/// (ADR-0567): over a graph far larger than the bound, each shape's funnel
/// reads stay at `cap + 1` per scanned arm, and the counter the PROFILE
/// Db Hits column reads equals the reads performed. The index-served shape
/// streams its posting and stops at the bound too.
#[test]
fn a_capped_probe_reads_cap_plus_one_for_every_scan_shape() {
    use crate::exec::test_support::exec_autocommit;
    const CAP: usize = 16;
    let g = Graph::default();
    exec_autocommit(
        &g,
        "UNWIND range(0, 999) AS i CREATE (:Person {name: 'Bob'}), (:Robot {name: 'Bob'}), \
         (:Other {name: 'Bob'})",
    )
    .unwrap();
    let probe = |np: &NodePattern| {
        let _ = crate::ctx::take_node_reads();
        let got = node_candidates_capped(
            &ExecGraph::read(&g),
            np,
            &Row::new(),
            &BTreeMap::new(),
            &[],
            CAP,
        )
        .unwrap();
        assert!(matches!(got, Some(Capped::Over)));
        crate::ctx::take_node_reads()
    };
    let name = [("name", Value::String("Bob".into()))];
    // A label and a map, no index.
    assert_eq!(probe(&pattern("p", &["Person"], Some(&name))), 17);
    // A map alone: the all-nodes scan, stopped at the bound.
    assert_eq!(probe(&pattern("p", &[], Some(&name))), 17);
    // A label and a map under a declared index: the posting is streamed and
    // stops at the bound, not read in full (1000 postings).
    exec_autocommit(&g, "CREATE INDEX person_name FOR (n:Person) ON (n.name)").unwrap();
    assert_eq!(probe(&pattern("p", &["Person"], Some(&name))), 17);
    // A label disjunction: one capped scan per arm.
    let mut either = pattern("p", &[], Some(&name));
    either.label_expr = Some(or_expr(&["Person", "Robot"]));
    assert_eq!(probe(&either), 34);
}

/// A negated label has no keyed scan: the funnel's all-nodes tail is a
/// superset, which the route must not read as a match count.
#[test]
fn only_exact_scan_shapes_answer_a_capped_probe() {
    let name = [("name", Value::String("Bob".into()))];
    let exact = pattern("p", &["Person"], Some(&name));
    assert!(exact.scan_answers_exactly());
    let mut either = pattern("p", &[], Some(&name));
    either.label_expr = Some(or_expr(&["A", "B"]));
    assert!(either.scan_answers_exactly());
    let mut not = pattern("p", &[], Some(&name));
    not.label_expr = Some(LabelExpr::Not(Box::new(LabelExpr::Label("A".into()))));
    assert!(!not.scan_answers_exactly());
}

/// Mixed-crossover disjunction: when one arm (`Person`) exceeds ADR-0493's
/// crossover threshold while a sibling arm (`Post`) stays index-served,
/// `seek_union` serves `Post` from its range index and falls back to a label
/// scan for `Person`, returning the deduplicated union rather than declining
/// to an all-nodes scan.
#[test]
fn mixed_crossover_disjunction_seeks_indexed_arm_and_scans_declined_arm() {
    let fixture = test_support::mixed_crossover_store();
    let g = &fixture.graph;
    g.begin_write().unwrap();
    let dual = g
        .create_node(
            vec!["Person".into(), "Post".into()],
            BTreeMap::from([("id".into(), Value::Int(42))]),
        )
        .unwrap();
    g.commit_write();

    let ids = candidates_with(
        g,
        &or_node(Some("n"), &["Person", "Post"]),
        &[comparison("n", "id", BinaryOp::Lt, Expr::Int(300))],
    );
    // Only a label scan on the crossover-declined `Person` arm can admit a
    // `Person` node past the `< 300` window.
    assert!(
        ids.contains(&fixture.far_person),
        "declined Person arm should fall back to label scan"
    );
    // Only a range seek on the `Post` arm excludes a `Post` node past `< 300`.
    assert!(
        !ids.contains(&fixture.far_post),
        "indexed Post arm should stay range-seeked"
    );
    // Dual-labeled node inside the window appears once in the deduplicated union.
    assert_eq!(ids.iter().filter(|&&id| id == dual).count(), 1);
}

/// When an earlier disjunction seek is only partially index-served (one arm
/// crossover-declined) and a later conjunct is fully index-served across every
/// arm, `Prepared::first_answered` prefers the fully-served seek instead of
/// preempting it with a label-scanned union.
#[test]
fn partially_scanned_disjunction_defers_to_later_fully_indexed_seek() {
    let g = Graph::default();
    g.begin_write().unwrap();
    let other = [("name", Value::String("other".into()))];
    test_support::seed_id_nodes(&g, &["Person"], 0..500, &other);
    test_support::seed_id_nodes(&g, &["Post"], 0..1300, &other);
    let target = g
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([
                ("id".into(), Value::Int(42)),
                ("name".into(), Value::String("target".into())),
            ]),
        )
        .unwrap();
    g.commit_write();
    test_support::range_index(&g, "Person", "id");
    test_support::range_index(&g, "Post", "id");
    test_support::range_index(&g, "Person", "name");
    test_support::range_index(&g, "Post", "name");

    let ids = candidates_with(
        &g,
        &or_node(Some("n"), &["Person", "Post"]),
        &[
            comparison("n", "id", BinaryOp::Lt, Expr::Int(300)),
            comparison("n", "name", BinaryOp::Eq, Expr::String("target".into())),
        ],
    );
    assert_eq!(
        ids,
        vec![target],
        "fully-indexed `name = 'target'` union must preempt partially-scanned `id < 300`"
    );
}

/// OR-union admits row-derived bounds (entering-row variables and
/// properties) when every non-target variable in each leaf is bound in the
/// entering row, keeping `node_reads` O(hits) instead of O(|L|). A null
/// row-bound arm yields empty hits without declining the union; an unbound
/// peer variable still declines to the scan tail.
#[test]
fn or_union_with_row_bound_variables_uses_index_seek() {
    use crate::exec::test_support::exec_autocommit;

    let g = Graph::default();
    exec_autocommit(&g, "CREATE INDEX item_id FOR (n:Item) ON (n.id)").unwrap();
    exec_autocommit(&g, "UNWIND range(0, 199) AS i CREATE (:Item {id: i})").unwrap();
    exec_autocommit(&g, "CREATE (:Anchor {ref1: 10, ref2: 150})").unwrap();

    let eg = ExecGraph::read(&g);
    let np = pattern("n", &["Item"], None);
    let params = BTreeMap::new();

    // 1. Two row-bound scalar variables: `n.id = x OR n.id = y`.
    let mut row = Row::new();
    row.insert("x".into(), Value::Int(10));
    row.insert("y".into(), Value::Int(150));
    let or_scalars = Expr::Binary {
        op: BinaryOp::Or,
        left: Box::new(comparison(
            "n",
            "id",
            BinaryOp::Eq,
            Expr::Variable(SmallName::from_name("x")),
        )),
        right: Box::new(comparison(
            "n",
            "id",
            BinaryOp::Eq,
            Expr::Variable(SmallName::from_name("y")),
        )),
    };
    let _ = crate::ctx::take_node_reads();
    let ids = node_candidates(&eg, &np, &row, &params, std::slice::from_ref(&or_scalars)).unwrap();
    let reads = crate::ctx::take_node_reads();
    assert_eq!(ids.len(), 2);
    assert!(
        reads <= 4,
        "OR-union with row-bound scalars must seek, not scan (reads={reads})"
    );

    // 2. Null in one arm (`x = null, y = 150`): empty hits for null arm,
    //    indexed hit for the other arm, still O(hits).
    let mut null_row = Row::new();
    null_row.insert("x".into(), Value::Null);
    null_row.insert("y".into(), Value::Int(150));
    let _ = crate::ctx::take_node_reads();
    let ids = node_candidates(&eg, &np, &null_row, &params, &[or_scalars]).unwrap();
    let reads = crate::ctx::take_node_reads();
    assert_eq!(ids.len(), 1);
    assert!(
        reads <= 2,
        "OR-union with one null arm must still seek the non-null arm (reads={reads})"
    );

    // 3. Property accesses on an outer-bound node: `n.id = a.ref1 OR n.id = a.ref2`.
    let anchor_ids = candidates(&g, &pattern("a", &["Anchor"], None));
    assert_eq!(anchor_ids.len(), 1);
    let anchor_node = eg.node_value(anchor_ids[0]);
    let mut prop_row = Row::new();
    prop_row.insert("a".into(), anchor_node);
    let or_props = Expr::Binary {
        op: BinaryOp::Or,
        left: Box::new(comparison(
            "n",
            "id",
            BinaryOp::Eq,
            Expr::property(
                Expr::Variable(SmallName::from_name("a")),
                SmallName::from_name("ref1"),
            ),
        )),
        right: Box::new(comparison(
            "n",
            "id",
            BinaryOp::Eq,
            Expr::property(
                Expr::Variable(SmallName::from_name("a")),
                SmallName::from_name("ref2"),
            ),
        )),
    };
    let _ = crate::ctx::take_node_reads();
    let ids = node_candidates(&eg, &np, &prop_row, &params, &[or_props]).unwrap();
    let reads = crate::ctx::take_node_reads();
    assert_eq!(ids.len(), 2);
    assert!(
        reads <= 4,
        "OR-union with outer-node property bounds must seek, not scan (reads={reads})"
    );

    // 4. Unbound peer variable declines the OR-union and falls back to scan.
    let or_unbound = Expr::Binary {
        op: BinaryOp::Or,
        left: Box::new(comparison(
            "n",
            "id",
            BinaryOp::Eq,
            Expr::Variable(SmallName::from_name("x")),
        )),
        right: Box::new(comparison(
            "n",
            "id",
            BinaryOp::Eq,
            Expr::Variable(SmallName::from_name("unbound")),
        )),
    };
    let ids = node_candidates(&eg, &np, &row, &params, &[or_unbound]).unwrap();
    assert_eq!(ids.len(), 200);
}
