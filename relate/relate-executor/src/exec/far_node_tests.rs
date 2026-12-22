use super::far_probe::take_far_equality_materializations;
use super::far_probe::take_far_node_index_rejects;
use super::far_probe::take_far_range_materializations;
use super::test_support::exec_autocommit;
use super::test_support::exec_cypher;
use super::*;
use crate::graph::Graph;

fn far_node_index_graph() -> Graph {
    let g = Graph::default();
    exec_autocommit(&g, "CREATE RANGE INDEX b_code FOR (b:B) ON (b.code)").unwrap();
    exec_autocommit(&g, "CREATE TEXT INDEX b_name FOR (b:B) ON (b.name)").unwrap();
    exec_autocommit(&g, "CREATE RANGE INDEX p_id FOR (p:P) ON (p.id)").unwrap();
    exec_autocommit(&g, "CREATE RANGE INDEX t_name FOR (t:T) ON (t.name)").unwrap();
    g.begin_write().unwrap();
    let a = g
        .create_node(
            vec!["A".into()],
            BTreeMap::from([("id".into(), Value::Int(1))]),
        )
        .unwrap();
    for (code, name) in [(1, "matching text"), (2, "other"), (3, "another")] {
        let b = g
            .create_node(
                vec!["B".into()],
                BTreeMap::from([
                    ("code".into(), Value::Int(code)),
                    ("loose".into(), Value::Int(code % 2)),
                    ("name".into(), Value::String(name.into())),
                ]),
            )
            .unwrap();
        g.create_rel(a, b, "R".into(), BTreeMap::new()).unwrap();
    }
    // A second P ties the label counts (P == F == 2), which keeps the
    // first pattern at its index-0 start via ADR-0351's leftmost
    // tie-break; the second pattern's bound, unlabeled `f` stays at
    // index 0 through the row-bound estimate (a bound element enumerates
    // exactly one candidate) — without it, `t:T` at 2 would beat the
    // unlabeled element's whole-graph estimate and displace the start.
    let p = g
        .create_node(
            vec!["P".into()],
            BTreeMap::from([("id".into(), Value::Int(7))]),
        )
        .unwrap();
    g.create_node(
        vec!["P".into()],
        BTreeMap::from([("id".into(), Value::Int(8))]),
    )
    .unwrap();
    for (i, tag) in ["wanted", "other"].into_iter().enumerate() {
        let f = g
            .create_node(
                vec!["F".into()],
                BTreeMap::from([("id".into(), Value::Int(i as i64))]),
            )
            .unwrap();
        let t = g
            .create_node(
                vec!["T".into()],
                BTreeMap::from([("name".into(), Value::String(tag.into()))]),
            )
            .unwrap();
        g.create_rel(f, p, "MEMBER".into(), BTreeMap::new())
            .unwrap();
        g.create_rel(f, t, "TAGGED".into(), BTreeMap::new())
            .unwrap();
    }
    g.commit_write();
    g
}

#[test]
fn far_node_range_index_prefilters_forced_neighbors() {
    let g = far_node_index_graph();
    let _ = take_far_node_index_rejects();
    let r = exec_cypher(
        &g,
        "MATCH (a:A {id: 1})-[:R]->(b:B) \
         WHERE b.code = 1 RETURN b.name AS name",
    );
    assert_eq!(r.rows, vec![vec![Value::String("matching text".into())]]);
    // The compound start selection (LABS-351) starts the walk at the
    // indexed `b` seek — the prefilter's forced-neighbor arm never runs
    // on this plan (0 rejects); the prefilter's coverage stays pinned by
    // the comma-joined and range/text prefilter-arming shapes below.
    assert_eq!(take_far_node_index_rejects(), 0);
}

#[test]
fn far_node_text_index_prefilters_forced_neighbors() {
    let g = far_node_index_graph();
    let _ = take_far_node_index_rejects();
    let r = exec_cypher(
        &g,
        "MATCH (a:A {id: 1})-[:R]->(b:B) \
         WHERE b.name CONTAINS 'matching' RETURN b.code AS code",
    );
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
    // The compound start selection (LABS-351) starts the walk at the
    // indexed `b` seek — the prefilter's forced-neighbor arm never runs
    // on this plan (0 rejects); the prefilter's coverage stays pinned by
    // the comma-joined and range/text prefilter-arming shapes below.
    assert_eq!(take_far_node_index_rejects(), 0);
}

#[test]
fn far_node_index_prefilters_a_comma_joined_second_pattern() {
    const QUERY: &str = "MATCH (f:F)-[:MEMBER]->(p:P), (f)-[:TAGGED]->(t:T) \
         WHERE p.id = 7 AND t.name = 'wanted' RETURN f.id AS id";
    let g = far_node_index_graph();
    let _ = take_far_node_index_rejects();
    let r = exec_cypher(&g, QUERY);
    assert_eq!(r.rows, vec![vec![Value::Int(0)]]);
    // ADR-0351: the first pattern's cheapest element is `p:P` (1 node),
    // so the pivoted plan starts there; with the row-bound estimate
    // (a bound element enumerates exactly one candidate) the second
    // pattern's bound `f` scores 1 and keeps its index-0 start, and the
    // pivoted first pattern's backward walk arms one prefilter rejection.
    // The prefilter's coverage on the original index-0 plan is pinned
    // with the start choice disabled below.
    assert_eq!(take_far_node_index_rejects(), 1);
    // The disabled run returns its results; the A/B assertions live
    // outside the closure, in the same frame as the pivoted ones.
    let (plain_rows, plain_rejects) = super::pivot::with_pivot_disabled(|| {
        let _ = take_far_node_index_rejects();
        let r = exec_cypher(&g, QUERY);
        (r.rows, take_far_node_index_rejects())
    });
    assert_eq!(plain_rows, vec![vec![Value::Int(0)]]);
    assert_eq!(plain_rejects, 1);
}

#[test]
fn far_node_without_a_declared_index_prefilters_from_the_lazy_postings() {
    let g = far_node_index_graph();
    let _ = take_far_node_index_rejects();
    let r = exec_cypher(
        &g,
        "MATCH (a:A {id: 1})-[:R]->(b:B) \
         WHERE b.loose = 1 RETURN b.code AS code ORDER BY code",
    );
    assert_eq!(r.rows, vec![vec![Value::Int(1)], vec![Value::Int(3)]]);
    // ADR-0614: the undeclared (B, loose) pair serves the probe from
    // the lazy equality postings, so the prefilter arms — the loose-0
    // neighbour is rejected by the probe, not left to the residual
    // path. (Pre-ADR-0614 this pinned the opposite: no declared pair,
    // no probe, the residual path.)
    assert_eq!(take_far_node_index_rejects(), 1);
}

/// The residual path stays for a probe the postings cannot serve: a
/// comparison window on the undeclared pair — the lazy postings answer
/// equalities only, so the prefilter cannot arm and the walk checks the
/// predicate per candidate (0 rejects, the same rows).
#[test]
fn far_node_comparison_window_without_an_index_stays_on_the_residual_path() {
    let g = far_node_index_graph();
    let _ = take_far_node_index_rejects();
    let r = exec_cypher(
        &g,
        "MATCH (a:A {id: 1})-[:R]->(b:B) \
         WHERE b.loose > 0 RETURN b.code AS code ORDER BY code",
    );
    assert_eq!(r.rows, vec![vec![Value::Int(1)], vec![Value::Int(3)]]);
    assert_eq!(take_far_node_index_rejects(), 0);
}

/// `(cid, length)` comments linked to one indexed person, plus unlinked
/// comments long enough to inflate the range estimate.
fn person_comment_graph(linked: &[(i64, i64)], unlinked_long: usize) -> Graph {
    let g = Graph::default();
    exec_autocommit(
        &g,
        "CREATE RANGE INDEX person_first FOR (p:Person) ON (p.firstName)",
    )
    .unwrap();
    exec_autocommit(
        &g,
        "CREATE RANGE INDEX person_last FOR (p:Person) ON (p.lastName)",
    )
    .unwrap();
    exec_autocommit(
        &g,
        "CREATE RANGE INDEX comment_length FOR (c:Comment) ON (c.length)",
    )
    .unwrap();
    g.begin_write().unwrap();
    let person = g
        .create_node(
            vec!["Person".into()],
            BTreeMap::from([
                ("firstName".into(), Value::String("Alfredo".into())),
                ("lastName".into(), Value::String("Gomez".into())),
            ]),
        )
        .unwrap();
    for &(cid, length) in linked {
        let comment = g
            .create_node(
                vec!["Comment".into()],
                BTreeMap::from([
                    ("cid".into(), Value::Int(cid)),
                    ("length".into(), Value::Int(length)),
                ]),
            )
            .unwrap();
        g.create_rel(comment, person, "commentHasCreator".into(), BTreeMap::new())
            .unwrap();
    }
    for i in 0..unlinked_long {
        g.create_node(
            vec!["Comment".into()],
            BTreeMap::from([
                ("cid".into(), Value::Int(10_000 + i as i64)),
                ("length".into(), Value::Int(500)),
            ]),
        )
        .unwrap();
    }
    g.commit_write();
    g
}

/// The far-range bound rides a function call on purpose: the runtime
/// funnel — and this probe's cardinality — resolves it through `eval`,
/// while the plan-time ladder's `range_rows` declines function-call
/// bounds (`Expr::seek_value` resolves literals and parameters only,
/// ADR-0486), so the start stays on the equality side and the far probe
/// is the machinery under test. A literal bound would price the window
/// in the ladder and displace the start onto the comment side (ADR-0486,
/// pinned in `pivot_tests`).
const LONG_COMMENT_QUERY: &str = "MATCH (p:Person)<-[:commentHasCreator]-(c:Comment) \
     WHERE p.firstName = 'Alfredo' AND p.lastName = 'Gomez' AND c.length > toInteger('100') \
     RETURN c.cid AS cid ORDER BY cid";

#[test]
fn broad_far_range_stays_on_the_residual_path() {
    let mut linked = vec![(1, 150)];
    linked.extend((2..=28).map(|cid| (cid, 10)));
    let g = person_comment_graph(&linked, 40);
    let _ = take_far_range_materializations();
    let _ = take_far_node_index_rejects();
    let _ = take_neighbor_walks();
    let r = exec_cypher(&g, LONG_COMMENT_QUERY);
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
    assert_eq!(take_far_range_materializations(), 0);
    assert_eq!(take_far_node_index_rejects(), 0);
    assert_eq!(take_neighbor_walks(), 28);
}

#[test]
fn selective_far_range_materializes_and_rejects_neighbors() {
    let mut linked = vec![(1, 150), (2, 180)];
    linked.extend((3..=2_002).map(|cid| (cid, 10)));
    let g = person_comment_graph(&linked, 0);
    let _ = take_far_range_materializations();
    let _ = take_far_node_index_rejects();
    let r = exec_cypher(&g, LONG_COMMENT_QUERY);
    assert_eq!(r.rows, vec![vec![Value::Int(1)], vec![Value::Int(2)]]);
    assert_eq!(take_far_range_materializations(), 1);
    assert_eq!(take_far_node_index_rejects(), 2_000);
}

#[test]
fn empty_far_estimate_does_not_expand() {
    let linked: Vec<_> = (1..=3).map(|cid| (cid, 10)).collect();
    let g = person_comment_graph(&linked, 0);
    let _ = take_neighbor_walks();
    let r = exec_cypher(
        &g,
        "MATCH (p:Person)<-[:commentHasCreator]-(c:Comment) \
         WHERE p.firstName = 'Alfredo' AND p.lastName = 'Gomez' AND c.length = -1 \
         RETURN c.cid AS cid",
    );
    assert!(r.rows.is_empty());
    assert_eq!(take_neighbor_walks(), 0);
}

#[test]
fn repeated_small_frontiers_materialize_once_their_total_catches_the_estimate() {
    let g = Graph::default();
    exec_autocommit(&g, "CREATE RANGE INDEX tag_name FOR (t:Tag) ON (t.name)").unwrap();
    exec_autocommit(
        &g,
        "CREATE RANGE INDEX person_last FOR (p:Person) ON (p.lastName)",
    )
    .unwrap();
    g.begin_write().unwrap();
    let tag = g
        .create_node(
            vec!["Tag".into()],
            BTreeMap::from([("name".into(), Value::String("Norah".into()))]),
        )
        .unwrap();
    for pid in 1..=10 {
        let person = g
            .create_node(
                vec!["Person".into()],
                BTreeMap::from([
                    ("pid".into(), Value::Int(pid)),
                    (
                        "lastName".into(),
                        Value::String(if pid == 10 { "Gurung" } else { "Other" }.into()),
                    ),
                ]),
            )
            .unwrap();
        let forum = g
            .create_node(vec!["Forum".into()], BTreeMap::new())
            .unwrap();
        g.create_rel(forum, tag, "forumHasTag".into(), BTreeMap::new())
            .unwrap();
        g.create_rel(forum, person, "hasModerator".into(), BTreeMap::new())
            .unwrap();
    }
    for extra in 11..=13 {
        g.create_node(
            vec!["Person".into()],
            BTreeMap::from([
                ("pid".into(), Value::Int(extra)),
                ("lastName".into(), Value::String("Gurung".into())),
            ]),
        )
        .unwrap();
    }
    g.commit_write();
    let _ = take_far_node_index_rejects();
    let r = exec_cypher(
        &g,
        "MATCH (t:Tag)<-[:forumHasTag]-(f:Forum)-[:hasModerator]->(p:Person) \
         WHERE t.name = 'Norah' AND p.lastName = 'Gurung' RETURN p.pid AS pid",
    );
    assert_eq!(r.rows, vec![vec![Value::Int(10)]]);
    // The compound start selection (LABS-351) starts at the
    // equality-indexed endpoint (both `t.name` and `p.lastName` carry
    // hits ~1), so the far-node estimate never materializes on this
    // plan (0 rejects); its dedup behavior stays pinned by the
    // comma-joined prefilter shapes.
    assert_eq!(take_far_node_index_rejects(), 0);
}

/// Twenty `M` memories mention two `E` entities (ten each); no index, so a
/// `WHERE r.user = ...` far-node seek is served from the lazy equality
/// postings, which have no count without building the bucket.
fn lazy_equality_graph() -> Graph {
    let g = Graph::default();
    g.begin_write().unwrap();
    let entities: Vec<_> = (0..2)
        .map(|k| {
            g.create_node(
                vec!["E".into()],
                BTreeMap::from([("key".into(), Value::Int(k))]),
            )
            .unwrap()
        })
        .collect();
    for i in 0..20_i64 {
        let m = g
            .create_node(
                vec!["M".into()],
                BTreeMap::from([
                    ("id".into(), Value::Int(i)),
                    ("user".into(), Value::String(format!("u{}", i % 4).into())),
                ]),
            )
            .unwrap();
        g.create_rel(
            m,
            entities[(i % 2) as usize],
            "MENTIONS".into(),
            BTreeMap::new(),
        )
        .unwrap();
    }
    g.commit_write();
    g
}

#[test]
fn far_node_lazy_equality_seek_waits_for_the_frontier() {
    // The aggregate carries `e` into the second MATCH, so no one-hop fold
    // serves it: each input row prepares its own far probe. Each `e` has
    // ten neighbors, fewer than the twenty `M` ids the label count bounds
    // the bucket by, so the probe filters the walked neighbors and never
    // builds the `user` bucket. Unpriced, it built the bucket per row.
    const QUERY: &str = "UNWIND [0, 1, 2, 3] AS b MATCH (m:M {id: b})-[:MENTIONS]->(e:E) \
         WITH e, count(*) AS c \
         MATCH (e)<-[:MENTIONS]-(r:M) WHERE r.user = 'u0' \
         RETURN r.id AS id ORDER BY id";
    let g = lazy_equality_graph();
    let _ = take_far_equality_materializations();
    let r = exec_cypher(&g, QUERY);
    let expected: Vec<Vec<Value>> = (0..20).step_by(4).map(|i| vec![Value::Int(i)]).collect();
    assert_eq!(r.rows, expected);
    assert_eq!(take_far_equality_materializations(), 0);
}

#[test]
fn equality_row_estimate_counts_the_bucket() {
    let g = far_node_index_graph();
    assert_eq!(
        g.pattern_equality_rows("B", "code", &Value::Int(1)),
        Some(1)
    );
    assert_eq!(
        g.pattern_equality_rows("B", "code", &Value::Int(9)),
        Some(0)
    );
    assert_eq!(g.pattern_equality_rows("B", "loose", &Value::Int(1)), None);
}

/// The probe's far-node property-map arm is lenient on shape alone: a
/// malformed map means no property seeks, but a cancelled statement and a
/// blown expression budget are statement-level failures that must reach the
/// caller, not degrade the plan into a seekless one. Each test prepares the
/// probe directly over `MATCH (a:A)-[:R]->(b:B {code: <expr>})` — `b` is the
/// far node whose map the probe evaluates.
mod far_probe_errors {
    use super::super::far_probe::FarProbe;
    use super::super::pushdown::Residual;
    use super::*;
    use crate::overlay::ExecGraph;
    use crate::row::Row;
    use relate_core::{CancelToken, Error, Result};

    fn prepare(graph: &ExecGraph<'_>, cypher: &str) -> Result<FarProbe> {
        let patterns = crate::exec::test_support::patterns(cypher);
        FarProbe::prepare(
            graph,
            &patterns[0],
            &Row::new(),
            &BTreeMap::new(),
            &Residual::empty(),
        )
    }

    /// A map whose evaluation walks a comprehension long enough to cross
    /// the statement's cancellation sampling window.
    const SLOW_MAP: &str =
        "MATCH (a:A)-[:R]->(b:B {code: size([x IN range(1, 5000) | x])}) RETURN b";

    #[test]
    fn a_cancelled_statement_aborts_the_probe_instead_of_dropping_its_seeks() {
        let g = Graph::default();
        let token = CancelToken::new();
        token.cancel();
        let view = ExecGraph::read(&g).with_cancel(Some(&token));
        let outcome = prepare(&view, SLOW_MAP);
        assert!(
            matches!(outcome, Err(Error::Cancelled)),
            "{:?}",
            outcome.err()
        );
    }

    #[test]
    fn an_expression_capped_map_fails_with_the_capacity_error() {
        let mut g = Graph::default();
        g.configure_expression_memory_limit(Some(1024));
        let view = ExecGraph::read(&g);
        let outcome = prepare(&view, SLOW_MAP);
        assert!(
            matches!(outcome, Err(Error::Capacity { .. })),
            "{:?}",
            outcome.err()
        );
    }

    #[test]
    fn a_malformed_map_stays_lenient_and_yields_no_property_seeks() {
        let g = Graph::default();
        let view = ExecGraph::read(&g);
        // A non-map value and a non-storable entry are shape errors: the
        // probe prepares without a seek for that node (the funnel raises the
        // typed error when it evaluates the same map).
        for malformed in [
            "MATCH (a:A)-[:R]->(b:B {code: 1 + 'x' + [1]}) RETURN b",
            "MATCH (a:A)-[:R]->(b:B {code: {nested: 1}}) RETURN b",
        ] {
            let probe =
                prepare(&view, malformed).expect("a shape error is not the probe's to raise");
            assert!(!probe.blocks_path(), "{malformed}");
        }
    }
}
