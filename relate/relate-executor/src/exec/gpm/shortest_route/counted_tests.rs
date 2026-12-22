//! Tests for trail-free, consumer-aware shortest-path execution (`counted.rs`
//! and `fold.rs`): exponential diamond DAG counting, multigraph/self-loop/
//! direction/bound parity against trail construction and GPM, engagement
//! counters, guard declines, and `u128` overflow handling.

use relate_core::Value;

use crate::exec::test_support::{build, exec_autocommit, Built};
use crate::graph::Graph;
use crate::overlay::ExecGraph;
use crate::shortest::dag::{CountOutcome, ShortestCount};

use super::counted::{take_counted_runs, without_shortest_count};
use super::fixtures::{gpm, run, sorted};

/// Build a layered diamond graph with `layers` width-2 layers between `start`
/// (`id: 0`) and `end` (`id: 2 * layers + 1`):
/// `start -> (L0_a, L0_b) -> (L1_a, L1_b) -> ... -> end`,
/// having exactly `2^layers` shortest paths of length `layers + 1`.
fn diamond_graph(layers: usize) -> Built {
    let n = 2 * layers + 2;
    let labels: Vec<&[&str]> = vec![&["N"]; n];
    let mut rels: Vec<(usize, usize, &str)> = Vec::new();
    let mut prev = vec![0usize];
    let mut next_id = 1usize;
    for _ in 0..layers {
        let a = next_id;
        let c = next_id + 1;
        next_id += 2;
        for &u in &prev {
            rels.push((u, a, "R"));
            rels.push((u, c, "R"));
        }
        prev = vec![a, c];
    }
    let end = next_id;
    for &u in &prev {
        rels.push((u, end, "R"));
    }
    build(&labels, &rels)
}

/// Build a rich multigraph with parallel edges, self-loops, cycles, multiple
/// rel types (`A`, `B`), and a disconnected component.
fn multigraph() -> Graph {
    let g = build(
        &[
            &["N", "G1"],
            &["N", "G1"],
            &["N", "G2"],
            &["N", "G2"],
            &["N", "G2"],
            &["N", "G3"], // disconnected
        ],
        &[
            // Parallel edges 0 -> 1 (2x A, 1x B)
            (0, 1, "A"),
            (0, 1, "A"),
            (0, 1, "B"),
            // Diamond 0 -> 2 -> 3 and 1 -> 3 (with parallel edges 1 -> 3)
            (0, 2, "A"),
            (2, 3, "A"),
            (1, 3, "A"),
            (1, 3, "A"),
            // Tail 3 -> 4 (2x A) and back-edge 4 -> 0 (cycle)
            (3, 4, "A"),
            (3, 4, "A"),
            (4, 0, "B"),
            // Self-loops on 0 and 3
            (0, 0, "A"),
            (3, 3, "A"),
            (3, 3, "A"),
        ],
    );
    g.graph
}

#[test]
fn exponential_diamond_counts_million_paths_without_enumerating_trails() {
    // 20 layers => 2^20 = 1,048,576 shortest paths of length 21.
    let built = diamond_graph(20);
    let g = &built.graph;
    let expected: i64 = 1 << 20;

    for query in [
        "MATCH p = allShortestPaths((a:N {id: 0})-[:R*]->(b:N {id: 41})) RETURN count(*)",
        "MATCH p = ALL SHORTEST (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN count(*)",
        "MATCH p = SHORTEST 1 GROUP (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN count(*)",
        "MATCH (a:N {id: 0}), (b:N {id: 41}) MATCH p = allShortestPaths((a)-[:R*]->(b)) RETURN count(*)",
        "MATCH (a:N {id: 0}), (b:N {id: 41}), p = allShortestPaths((a)-[:R*]->(b)) RETURN count(*)",
    ] {
        let _ = take_counted_runs();
        let rows = exec_autocommit(g, query)
            .unwrap_or_else(|e| panic!("failed on query `{query}`: {e}"))
            .rows;
        assert_eq!(rows, vec![vec![Value::Int(expected)]], "query: {query}");
        assert!(
            take_counted_runs() > 0,
            "trail-free counted path must engage for: {query}"
        );
    }

    // Grouped by length(p) + aggregates over 2^20 paths in O(|V| + |E|).
    let _ = take_counted_runs();
    let (grouped, _) = run(
        g,
        "MATCH p = allShortestPaths((a:N {id: 0})-[:R*]->(b:N {id: 41})) \
         RETURN length(p), count(*), min(length(p)), max(length(p)), sum(length(p)), avg(length(p))",
    );
    assert_eq!(
        grouped,
        vec![vec![
            Value::Int(21),
            Value::Int(expected),
            Value::Int(21),
            Value::Int(21),
            Value::Int(21 * expected),
            Value::Float(21.0),
        ]]
    );
    // Plain length(p) with SKIP/LIMIT over 2^20 paths stops early without
    // buffering the million rows.
    let _ = take_counted_runs();
    let (paged, _) = run(
        g,
        "MATCH p = allShortestPaths((a:N {id: 0})-[:R*]->(b:N {id: 41})) \
         RETURN length(p) SKIP 1000000 LIMIT 5",
    );
    assert_eq!(paged, vec![vec![Value::Int(21)]; 5]);
    assert!(take_counted_runs() > 0);

    // SKIP past every shortest path still runs the counted route and yields empty.
    let _ = take_counted_runs();
    let (past_end, _) = run(
        g,
        "MATCH p = allShortestPaths((a:N {id: 0})-[:R*]->(b:N {id: 41})) \
         RETURN length(p) SKIP 2000000 LIMIT 5",
    );
    assert!(past_end.is_empty());
    assert!(take_counted_runs() > 0);

    // LIMIT 0 short-circuits before the MATCH runs at all (REL8-3150).
    let _ = take_counted_runs();
    let (empty, _) = run(
        g,
        "MATCH p = allShortestPaths((a:N {id: 0})-[:R*]->(b:N {id: 41})) \
         RETURN length(p) LIMIT 0",
    );
    assert!(empty.is_empty());
    assert_eq!(take_counted_runs(), 0);
}

#[test]
fn sixty_layer_diamond_counts_quintillion_paths_in_milliseconds() {
    // 60 layers => 2^60 = 1,152,921,504,606,846,976 paths (fits in i64).
    let built = diamond_graph(60);
    let expected: i64 = 1i64 << 60;
    let _ = take_counted_runs();
    let (rows, _) = run(
        &built.graph,
        "MATCH p = allShortestPaths((a:N {id: 0})-[:R*]->(b:N {id: 121})) RETURN length(p), count(*)",
    );
    assert_eq!(rows, vec![vec![Value::Int(61), Value::Int(expected)]]);
    assert!(take_counted_runs() > 0);
}

#[test]
fn u128_count_and_overflow_are_handled_cleanly() {
    // 64 layers => 2^64 fits in u128 (exceeds i64).
    let b64 = diamond_graph(64);
    let view64 = ExecGraph::read(&b64.graph);
    let search64 = crate::shortest::test_support::keeping(
        &crate::shortest::test_support::search(&view64, relate_ir::Direction::Outgoing, u32::MAX),
        true,
    );
    let start64 = b64.nodes[0];
    let end64 = *b64.nodes.last().unwrap();
    assert_eq!(
        search64.all_shortest_count(start64, end64).unwrap(),
        CountOutcome::Some(ShortestCount {
            depth: 65,
            count: 1u128 << 64,
        })
    );

    // 129 layers => 2^129 overflows u128 cleanly to CountOutcome::Overflow.
    let b129 = diamond_graph(129);
    let view129 = ExecGraph::read(&b129.graph);
    let search129 = crate::shortest::test_support::keeping(
        &crate::shortest::test_support::search(&view129, relate_ir::Direction::Outgoing, u32::MAX),
        true,
    );
    let start129 = b129.nodes[0];
    let end129 = *b129.nodes.last().unwrap();
    assert_eq!(
        search129.all_shortest_count(start129, end129).unwrap(),
        CountOutcome::Overflow
    );
}

#[test]
fn multigraph_parity_across_selectors_directions_bounds_and_consumers() {
    let g = multigraph();
    let queries = [
        // Parallel edges multiply allShortestPaths count (0->1->3 has 2*2=4 :A paths, 0->2->3 has 1 => 5 total)
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*]->(b:N {id: 3})) RETURN count(*)",
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*]->(b:N {id: 3})) RETURN count(p)",
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*]->(b:N {id: 3})) RETURN length(p), count(*)",
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A|B*]->(b:N {id: 3})) RETURN length(p), count(*)",
        "MATCH p = allShortestPaths((a:N {id: 0})-[*]->(b:N {id: 4})) RETURN length(p), count(*)",
        // Undirected + reversed
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*]-(b:N {id: 4})) RETURN length(p), count(*)",
        "MATCH p = allShortestPaths((a:N {id: 4})<-[:A*]-(b:N {id: 0})) RETURN length(p), count(*)",
        // Zero-length bounds & self-loops
        "MATCH p = ALL SHORTEST (a:N {id: 0})-[:A*0..3]->(b:N {id: 0}) RETURN length(p), count(*)",
        "MATCH p = ALL SHORTEST (a:N {id: 3})-[:A*1..3]->(b:N {id: 3}) RETURN length(p), count(*)",
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*0..3]->(b:N)) RETURN b.id, length(p), count(*) ORDER BY b.id",
        // Disconnected pair (0 paths)
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*]->(b:N {id: 5})) RETURN count(*), min(length(p)), max(length(p)), sum(length(p)), avg(length(p))",
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*]->(b:N {id: 5})) RETURN length(p), count(*)",
        "MATCH p = shortestPath((a:N {id: 0})-[:A*]->(b:N {id: 5})) RETURN length(p)",
        // Single-path selectors: length(p), count(*), min/max/sum/avg, size(nodes/relationships)
        "MATCH p = shortestPath((a:N {id: 0})-[:A*]->(b:N {id: 4})) RETURN length(p)",
        "MATCH p = shortestPath((a:N {id: 0})-[:A*]->(b:N {id: 4})) RETURN size(relationships(p)), size(nodes(p))",
        "MATCH p = ANY SHORTEST (a:N)-[:A*1..3]->(b:N) RETURN count(*), min(length(p)), max(length(p)), sum(length(p)), count(DISTINCT length(p))",
        "MATCH p = SHORTEST 1 (a:G1)-[:A*1..3]->(b:G2) RETURN a.id, b.id, length(p) ORDER BY a.id, b.id",
        // Fan (one end bound, other unbound) and batched fan (multiple origins)
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*1..3]->(b:N)) WHERE a <> b RETURN b.id, length(p), count(*) ORDER BY b.id",
        "MATCH p = ALL SHORTEST (a:G1)-[:A*1..3]->(b:G2) RETURN a.id, b.id, length(p), count(*) ORDER BY a.id, b.id",
        "MATCH p = ALL SHORTEST (a:N)-[:A*1..3]->(b:N) RETURN length(p), count(*) ORDER BY length(p)",
        // SHORTEST k and SHORTEST k GROUPS
        "MATCH p = SHORTEST 3 (a:N {id: 0})-[:A*1..3]->(b:N {id: 3}) RETURN length(p), count(*) ORDER BY length(p)",
        "MATCH p = SHORTEST 2 GROUPS (a:N {id: 0})-[:A*1..3]->(b:N {id: 3}) RETURN length(p), count(*) ORDER BY length(p)",
        "MATCH p = SHORTEST 3 (a:G1)-[:A*1..3]->(b:G2) RETURN a.id, count(*) ORDER BY a.id",
    ];

    for query in queries {
        let _ = take_counted_runs();
        let (fast, _) = run(&g, query);
        let engaged = take_counted_runs();
        assert!(engaged > 0, "counted fold must engage for: {query}");

        let (trail_route, _) = without_shortest_count(|| run(&g, query));
        assert_eq!(
            sorted(fast.clone()),
            sorted(trail_route),
            "counted vs trail-route mismatch on: {query}"
        );
        assert_eq!(
            sorted(fast),
            gpm(&g, query),
            "counted vs GPM mismatch on: {query}"
        );
    }
}

#[test]
fn path_materializing_and_path_predicate_queries_decline_cleanly() {
    let g = multigraph();
    let declining = [
        // Reading the path value itself or its elements
        "MATCH p = shortestPath((a:N {id: 0})-[:A*]->(b:N {id: 4})) RETURN p",
        "MATCH p = shortestPath((a:N {id: 0})-[:A*]->(b:N {id: 4})) RETURN nodes(p)",
        "MATCH p = shortestPath((a:N {id: 0})-[:A*]->(b:N {id: 4})) RETURN relationships(p)",
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*]->(b:N {id: 3})) RETURN count(DISTINCT p)",
        // Reading the relationship variable directly
        "MATCH p = shortestPath((a:N {id: 0})-[r:A*]->(b:N {id: 4})) RETURN r",
        // Path-dependent WHERE predicate
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*]->(b:N {id: 3})) WHERE any(n IN nodes(p) WHERE n.id = 2) RETURN count(*)",
        // Keyword selector with non-length path WHERE (inspects path nodes)
        "MATCH p = ALL SHORTEST (a:N {id: 0})-[:A*]->(b:N) WHERE any(n IN nodes(p) WHERE n.id = 2) RETURN count(*)",
    ];

    for query in declining {
        let _ = take_counted_runs();
        let (actual, _) = run(&g, query);
        assert_eq!(
            take_counted_runs(),
            0,
            "must decline trail-free fold for: {query}"
        );
        let (expected, _) = without_shortest_count(|| run(&g, query));
        assert_eq!(
            sorted(actual),
            sorted(expected),
            "declined query must match walker on: {query}"
        );
    }
}

#[test]
fn empty_input_rows_and_51n23_preserve_exact_semantics() {
    let g = multigraph();

    // Empty upstream MATCH -> ungrouped count(*) returns 0, min returns null.
    let (rows, _) = run(
        &g,
        "MATCH (a:Missing), (b:N) MATCH p = allShortestPaths((a)-[:A*]->(b)) RETURN count(*), min(length(p))",
    );
    assert_eq!(rows, vec![vec![Value::Int(0), Value::Null]]);

    // 51N23: same-node pair with positive bound in function spelling still errors.
    let Err(err) = exec_autocommit(
        &g,
        "MATCH p = allShortestPaths((a:N {id: 0})-[:A*1..3]->(b:N {id: 0})) RETURN count(*)",
    ) else {
        panic!("51N23 must still raise for common end nodes with min > 0");
    };
    assert!(
        err.to_string().contains("ShortestPathCommonEndNodes"),
        "unexpected error: {err}"
    );
}

#[test]
fn pokec_q26_q27_q28_q32_depth_only_and_length_residual_counted_fold() {
    let g = multigraph();
    let queries = [
        // q26 shape: SHORTEST 1 fan with a <> b grouped by length(p)
        "MATCH p = SHORTEST 1 (a:N {id: 0})-[:A*..2]-(b:N) WHERE a <> b RETURN length(p) AS hops, count(*) AS users ORDER BY hops",
        // q27 shape: SHORTEST 1 fan with a <> b AND endpoint property filter
        "MATCH p = SHORTEST 1 (a:N {id: 0})-[:A*..2]-(b:N) WHERE a <> b AND b.id >= 2 RETURN length(p) AS hops, count(*) AS users ORDER BY hops",
        // q28 shape: SHORTEST 1 fan with a <> b AND endpoint property filter AND length(p) >= 2
        "MATCH p = SHORTEST 1 (a:N {id: 0})-[:A*..2]-(b:N) WHERE a <> b AND b.id >= 2 AND length(p) >= 2 RETURN length(p) AS hops, count(*) AS users ORDER BY hops",
        // q32 shape: ALL SHORTEST fan with a <> b grouped by length(p)
        "MATCH p = ALL SHORTEST (a:N {id: 0})-[:A*..2]-(b:N) WHERE a <> b RETURN length(p) AS hops, count(*) AS paths ORDER BY hops",
        // ALL SHORTEST with length(p) > 1 post-filter
        "MATCH p = ALL SHORTEST (a:N {id: 0})-[:A*]->(b:N) WHERE length(p) > 1 RETURN count(*)",
        // Row-dependent length residual + endpoint key (`needs_row = true`)
        "MATCH p = SHORTEST 1 (a:N {id: 0})-[:A*..3]->(b:N) WHERE length(p) + b.id > 3 RETURN b.id, length(p), count(*) ORDER BY b.id",
    ];

    for query in queries {
        let _ = take_counted_runs();
        let (fast, _) = run(&g, query);
        let engaged = take_counted_runs();
        assert!(engaged > 0, "counted fold must engage for: {query}");

        let (trail_route, _) = without_shortest_count(|| run(&g, query));
        assert_eq!(
            fast, trail_route,
            "counted vs trail-route mismatch on: {query}"
        );
        assert_eq!(
            sorted(fast),
            gpm(&g, query),
            "counted vs GPM mismatch on: {query}"
        );
    }
}
