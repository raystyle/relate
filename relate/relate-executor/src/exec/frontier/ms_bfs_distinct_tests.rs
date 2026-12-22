//! Differential, overlay, profiling, and edge-case tests for:
//! - Zero-row MS-BFS popcount / streaming `DISTINCT` fold (quantified varlen
//!   and fixed-length chains, Shapes A and B), and
//! - `EXISTS` unreachable-target short-circuit, bound-endpoint admission,
//!   outer-variable carry, and `WHERE s <> t` boundary-pair predicates.

use relate_core::{CancelToken, Error, Value};

use crate::exec::test_support::{
    exec_cypher, profiled, same_rows, served, try_exec_cypher_on, write_scratch, Builder,
};
use crate::graph::Graph;
use crate::metrics::KernelRung;
use crate::overlay::ExecGraph;

use super::ms_bfs::{take_ms_bfs_engagements, with_ms_bfs_disabled};
use super::with_frontier_disabled;

/// Build an LSQB-style social + tag graph spanning 3 64-lane chunks (150 `:Person`
/// nodes, 24 `:Tag` nodes, 12 `:Topic` nodes) with `KNOWS`, `HAS_INTEREST`, and
/// `IN_TOPIC` edges plus disconnected persons and self-loops.
fn build_lsqb_graph() -> Graph {
    let b = Builder::new();
    let persons: Vec<_> = (0..150)
        .map(|i| {
            b.prop_node(
                &format!("p{i}"),
                &["Person"],
                &[("tier", Value::Int(i % 4))],
            )
        })
        .collect();
    let tags: Vec<_> = (0..24)
        .map(|i| {
            b.prop_node(
                &format!("t{i}"),
                &["Tag"],
                &[("hot", Value::Bool(i % 2 == 0))],
            )
        })
        .collect();
    let topics: Vec<_> = (0..12)
        .map(|i| b.node(&format!("top{i}"), &["Topic"]))
        .collect();

    // Self-loops on a few persons.
    b.rel(persons[0], persons[0], "KNOWS", &[]);
    b.rel(persons[70], persons[70], "KNOWS", &[]);

    // Dense social links across the first 135 persons; last 15 are isolated.
    for i in 0..135 {
        b.rel(persons[i], persons[(i + 1) % 135], "KNOWS", &[]);
        b.rel(persons[i], persons[(i + 7) % 135], "KNOWS", &[]);
        if i % 3 == 0 {
            b.rel(persons[i], persons[(i + 29) % 135], "KNOWS", &[]);
        }
    }
    // Interests: each active person connects to 2-3 tags.
    for i in 0..130 {
        b.rel(persons[i], tags[i % 24], "HAS_INTEREST", &[]);
        b.rel(persons[i], tags[(i * 3 + 5) % 24], "HAS_INTEREST", &[]);
    }
    // Tags -> Topics.
    for j in 0..24 {
        b.rel(tags[j], topics[j % 12], "IN_TOPIC", &[]);
        b.rel(tags[j], topics[(j + 3) % 12], "IN_TOPIC", &[]);
    }
    b.done()
}

/// Build a cyclic varlen graph with `:S`, `:T`, `:M` nodes, self-loops,
/// parallel edges, and 2/3-cycles across 140 nodes.
fn build_varlen_graph() -> Graph {
    let b = Builder::new();
    let mut nodes = Vec::with_capacity(140);
    for i in 0..140 {
        let labels: &[&str] = match i % 5 {
            0 => &["S", "T"],
            1 | 2 => &["S"],
            3 => &["T"],
            _ => &["M"],
        };
        nodes.push(b.prop_node(
            &format!("n{i}"),
            labels,
            &[(
                "tag",
                Value::String(if i % 2 == 0 { "hot" } else { "cold" }.into()),
            )],
        ));
    }
    // Self-loops, parallel edges, cycles.
    b.rel(nodes[0], nodes[0], "R", &[]);
    b.rel(nodes[65], nodes[65], "R", &[]);
    b.rel(nodes[1], nodes[2], "R", &[]);
    b.rel(nodes[1], nodes[2], "R", &[]);
    b.rel(nodes[3], nodes[4], "R", &[]);
    b.rel(nodes[4], nodes[3], "R", &[]);
    for i in 5..125 {
        for step in [1, 3, 7, 11] {
            b.rel(nodes[i], nodes[(i + step) % 125], "R", &[]);
        }
    }
    b.done()
}

fn assert_ms_bfs_parity(g: &Graph, cypher: &str, expect_engaged: bool) {
    let _ = take_ms_bfs_engagements();
    let with_ms = exec_cypher(g, cypher);
    let engagements = take_ms_bfs_engagements();
    if expect_engaged {
        assert!(
            engagements >= 1,
            "expected ms_bfs to engage for `{cypher}`, got {engagements}"
        );
    } else {
        assert_eq!(
            engagements, 0,
            "expected ms_bfs to decline for `{cypher}`, got {engagements}"
        );
    }
    let baseline = with_ms_bfs_disabled(|| exec_cypher(g, cypher));
    assert!(
        same_rows(&with_ms, &baseline),
        "parity mismatch for `{cypher}`:\nwith ms_bfs: {:?}\nbaseline:    {:?}",
        with_ms.rows,
        baseline.rows,
    );
}

#[test]
fn lsqb_q21_fixed_chain_shape_a_and_b_parity() {
    let g = build_lsqb_graph();
    let engaged_queries = [
        // LSQB Q21 canonical shape: 2-hop disjoint types, WITH DISTINCT a, t RETURN count(*).
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) \
         WITH DISTINCT a, t RETURN count(*) AS c",
        // All metrics simultaneously with aliases.
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) \
         WITH DISTINCT a AS src, t AS dst \
         RETURN count(*) AS pairs, count(src) AS p2, count(dst) AS p3, \
                count(DISTINCT src) AS ds, count(DISTINCT dst) AS dt",
        // Single-endpoint WITH DISTINCT (target only / start only).
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) \
         WITH DISTINCT t RETURN count(*) AS c1, count(t) AS c2, count(DISTINCT t) AS c3",
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) \
         WITH DISTINCT a RETURN count(*) AS c1, count(a) AS c2, count(DISTINCT a) AS c3",
        // Shape B: direct RETURN count(DISTINCT ...) without WITH.
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) \
         RETURN count(DISTINCT a) AS ds, count(DISTINCT t) AS dt",
        // 3-hop disjoint chain with intermediate node property filter.
        "MATCH (a:Person)-[:KNOWS]->(b:Person)-[:HAS_INTEREST]->(t:Tag)-[:IN_TOPIC]->(top:Topic) \
         WHERE b.tier >= 1 AND t.hot = true \
         WITH DISTINCT a, top RETURN count(*) AS pairs, count(DISTINCT top) AS dt",
        // 2-hop same-type chain with `a <> c` (edge-uniqueness proved by k=2 & Distinct).
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) \
         WHERE a <> c WITH DISTINCT a, c RETURN count(*) AS pairs, count(DISTINCT a) AS ds",
        // REPEATABLE ELEMENTS allows any k >= 2 even with same rel type and no a <> c.
        "MATCH REPEATABLE ELEMENTS (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person) \
         WITH DISTINCT a, c RETURN count(*) AS pairs, count(DISTINCT c) AS dt",
        // Empty seeds return 0 cleanly.
        "MATCH (a:NonExistent)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) \
         WITH DISTINCT a, t RETURN count(*) AS pairs, count(DISTINCT a) AS ds, count(DISTINCT t) AS dt",
    ];
    for q in engaged_queries {
        assert_ms_bfs_parity(&g, q, true);
    }

    // Declined shapes must match baseline with zero MS-BFS engagements.
    let declined_queries = [
        // 2-hop same-type WITHOUT `a <> c` under DIFFERENT RELATIONSHIPS must decline.
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:KNOWS]-(c:Person) \
         WITH DISTINCT a, c RETURN count(*) AS pairs",
        // Non-distinct count(*) without WITH DISTINCT counts paths, not distinct pairs.
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) RETURN count(*) AS c",
        // Non-distinct count(t) without WITH DISTINCT counts paths.
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) RETURN count(t) AS c",
    ];
    for q in declined_queries {
        assert_ms_bfs_parity(&g, q, false);
    }
}

#[test]
fn quantified_varlen_distinct_fold_shapes_a_and_b_parity() {
    let g = build_varlen_graph();
    let engaged_queries = [
        // Shape A: both endpoints, directed & undirected, with & without a <> b.
        "MATCH (a:S)-[:R*1..3]->(b:T) WITH DISTINCT a, b \
         RETURN count(*) AS pairs, count(DISTINCT a) AS ds, count(DISTINCT b) AS dt",
        "MATCH (a:S)-[:R*0..3]-(b:T) WHERE a <> b WITH DISTINCT a, b \
         RETURN count(*) AS pairs, count(DISTINCT a) AS ds, count(DISTINCT b) AS dt",
        "MATCH (a:S)-[:R*1..3]-(b:T) WHERE a <> b AND b.tag = 'hot' \
         WITH DISTINCT a, b RETURN count(*) AS pairs",
        // Shape A: single endpoint.
        "MATCH (a:S)-[:R*1..3]->(b:T) WITH DISTINCT b RETURN count(*) AS dt",
        "MATCH (a:S)-[:R*1..3]->(b:T) WITH DISTINCT a RETURN count(*) AS ds",
        // Shape B: direct RETURN count(DISTINCT ...).
        "MATCH (a:S)-[:R*1..3]->(b:T) RETURN count(DISTINCT b) AS dt",
        "MATCH (a:S)-[:R*1..3]->(b:T) RETURN count(DISTINCT a) AS ds, count(DISTINCT b) AS dt",
        "MATCH (a:S)-[:R*0..3]-(b:T) WHERE a <> b RETURN count(DISTINCT a) AS ds, count(DISTINCT b) AS dt",
        // Unlabeled / anonymous start with Shape B on target.
        "MATCH (:S)-[:R*1..3]->(b:T) RETURN count(DISTINCT b) AS dt",
        // Empty seed set.
        "MATCH (a:Ghost)-[:R*1..]->(b:T) RETURN count(DISTINCT b) AS dt",
    ];
    for q in engaged_queries {
        assert_ms_bfs_parity(&g, q, true);
    }

    // PROFILE records KernelRung::FrontierNfa and frontier counters for the fold.
    let records = profiled(
        &g,
        "MATCH (a:S)-[:R*1..3]->(b:T) WITH DISTINCT a, b RETURN count(*) AS c",
    );
    let rec = served(&records);
    assert_eq!(rec.kernel, Some(KernelRung::FrontierNfa));
    assert!(
        rec.frontier.edge_visits > 0,
        "expected frontier edge_visits > 0, got {:?}",
        rec.frontier
    );

    // The fold counts distinct endpoints from bitmasks and never the walks
    // that reach them, so the `MATCH`'s rows are unmeasured (ADR-0866), in
    // both shapes — not the one folded row reported as a count.
    for query in [
        "MATCH (a:S)-[:R*1..3]->(b:T) WITH DISTINCT a, b RETURN count(*) AS c",
        "MATCH (a:S)-[:R*1..3]->(b:T) RETURN count(DISTINCT b) AS dt",
    ] {
        let records = profiled(&g, query);
        let rec = served(&records);
        assert_eq!(rec.kernel, Some(KernelRung::FrontierNfa), "{query}");
        assert_eq!(
            rec.rows, None,
            "the reachability fold leaves the MATCH's rows empty: {query}"
        );
    }
}

#[test]
fn distinct_fold_overlay_and_cancellation() {
    let g = build_lsqb_graph();
    let scratch = write_scratch(&g);
    {
        let view = ExecGraph::write(&g, &scratch);
        try_exec_cypher_on(
            &view,
            "CREATE (p:Person {id: 'new_p', tier: 2})-[:KNOWS]->(m:Person {id: 'new_m', tier: 2})\
             -[:HAS_INTEREST]->(t:Tag {id: 'new_t', hot: true})",
        )
        .unwrap();
        let q = "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) \
                 WITH DISTINCT a, t RETURN count(*) AS pairs, count(DISTINCT t) AS dt";
        let _ = take_ms_bfs_engagements();
        let with_ms = try_exec_cypher_on(&view, q).unwrap();
        assert!(take_ms_bfs_engagements() >= 1);
        let baseline = with_ms_bfs_disabled(|| try_exec_cypher_on(&view, q).unwrap());
        assert!(same_rows(&with_ms, &baseline));
    }

    // Pre-cancelled token surfaces Error::Cancelled from the fixed-chain fold.
    let token = CancelToken::new();
    token.cancel();
    let view = ExecGraph::read(&g).with_cancel(Some(&token));
    match try_exec_cypher_on(
        &view,
        "MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag) \
         WITH DISTINCT a, t RETURN count(*) AS c",
    ) {
        Err(Error::Cancelled) => {}
        Err(other) => panic!("expected Cancelled, got {other:?}"),
        Ok(_) => panic!("cancelled distinct fold must return an error"),
    }
}

#[test]
fn exists_unreachable_target_short_circuits_and_respects_overlay() {
    let g = build_varlen_graph();
    let total_s = exec_cypher(&g, "MATCH (s:S) RETURN count(s) AS c").rows[0][0].clone();

    // Uninterned target label short-circuits without traversing any edges,
    // even for unbounded `*1..` over a dense cyclic graph.
    let q_exists =
        "MATCH (s:S) WHERE EXISTS { (s)-[:R*1..]->(:NeverExisted) } RETURN count(s) AS c";
    let q_not_exists =
        "MATCH (s:S) WHERE NOT EXISTS { (s)-[:R*1..]->(:NeverExisted) } RETURN count(s) AS c";

    assert_eq!(exec_cypher(&g, q_exists).rows, vec![vec![Value::Int(0)]]);
    assert_eq!(exec_cypher(&g, q_not_exists).rows, vec![vec![total_s]]);

    for q in [q_exists, q_not_exists] {
        let records = profiled(&g, q);
        let total_frontier_edges: u64 = records.iter().map(|r| r.frontier.edge_visits).sum();
        assert_eq!(
            total_frontier_edges, 0,
            "unreachable target must short-circuit with 0 frontier edge visits for `{q}`"
        );
    }

    // Bounded parity check against the stood-down walker.
    for q in [
        "MATCH (s:S) WHERE EXISTS { (s)-[:R*1..2]->(:NeverExisted) } RETURN count(s) AS c",
        "MATCH (s:S) WHERE NOT EXISTS { (s)-[:R*1..2]->(:NeverExisted) } RETURN count(s) AS c",
    ] {
        let fast = exec_cypher(&g, q);
        let baseline = with_frontier_disabled(|| exec_cypher(&g, q));
        assert!(same_rows(&fast, &baseline));
    }

    // Write overlay introducing a previously uninterned target label MUST NOT short-circuit.
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);
    try_exec_cypher_on(
        &view,
        "MATCH (s:S {id: 'n0'}) CREATE (s)-[:R]->(:BrandNewTarget {id: 'fresh'})",
    )
    .unwrap();
    let q_new =
        "MATCH (s:S) WHERE EXISTS { (s)-[:R*1..2]->(:BrandNewTarget) } RETURN count(s) AS c";
    let fast = try_exec_cypher_on(&view, q_new).unwrap();
    let baseline = with_frontier_disabled(|| try_exec_cypher_on(&view, q_new).unwrap());
    assert!(same_rows(&fast, &baseline));
    assert!(
        matches!(fast.rows[0][0], Value::Int(n) if n >= 1),
        "expected >= 1 source reaching uncommitted :BrandNewTarget, got {:?}",
        fast.rows
    );
}

#[test]
fn exists_bound_endpoints_outer_vars_and_boundary_pair_neq() {
    let g = build_varlen_graph();
    let queries = [
        // Both endpoints bound in the outer row.
        "MATCH (a:S), (b:T) WHERE a.id IN ['n0', 'n1', 'n5', 'n130'] \
         AND b.id IN ['n0', 'n3', 'n8', 'n133'] \
         AND EXISTS { (a)-[:R*1..3]->(b) } \
         RETURN a.id, b.id",
        // Bound endpoints + unrelated outer variable carried in the row.
        "MATCH (a:S), (b:T), (c:M) WHERE a.id IN ['n5', 'n6'] \
         AND b.id IN ['n8', 'n13'] AND c.id = 'n4' \
         AND EXISTS { (a)-[:R*1..3]->(b) } \
         RETURN a.id, b.id, c.id",
        // EXISTS with WHERE clause (`s <> t`) through probe_multi_pattern_exists.
        "MATCH (a:S) WHERE EXISTS { MATCH (a)-[:R*0..2]-(b:S) WHERE a <> b } \
         RETURN count(a) AS c",
        // EXISTS with WHERE clause (`s <> t` AND target property predicate).
        "MATCH (a:S) WHERE EXISTS { MATCH (a)-[:R*0..2]-(b:T) WHERE a <> b AND b.tag = 'hot' } \
         RETURN count(a) AS c",
        // NOT EXISTS with WHERE `s <> t` on undirected cycle graph.
        "MATCH (a:S) WHERE NOT EXISTS { MATCH (a)-[:R*1..2]-(b:S) WHERE a <> b } \
         RETURN count(a) AS c",
        // Prebound target is Null (from OPTIONAL MATCH): EXISTS must return false.
        "MATCH (a:S) WHERE a.id IN ['n0', 'n5'] \
         OPTIONAL MATCH (a)-[:NONEXISTENT]->(b:T) \
         WITH a, b WHERE EXISTS { (a)-[:R*1..3]->(b) } \
         RETURN a.id",
        // Single-seed EXISTS with bound endpoints and `s <> t` (same node a = b).
        "MATCH (a:S) WHERE a.id IN ['n0', 'n5'] \
         WITH a, a AS b WHERE EXISTS { MATCH (a)-[:R*0..2]-(b) WHERE a <> b } \
         RETURN a.id",
    ];
    for q in queries {
        let fast = exec_cypher(&g, q);
        let baseline = with_frontier_disabled(|| exec_cypher(&g, q));
        assert!(
            same_rows(&fast, &baseline),
            "EXISTS parity mismatch for `{q}`:\nfast:     {:?}\nbaseline: {:?}",
            fast.rows,
            baseline.rows,
        );
    }
}
