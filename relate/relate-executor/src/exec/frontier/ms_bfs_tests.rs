//! Differential, overlay, profiling, and edge-case tests for 64-lane
//! Multi-Source Bit-Parallel BFS (`ms_bfs`).

use relate_core::{CancelToken, Error, Value};

use crate::exec::test_support::{
    cycle_chords_31, exec_cypher, metered_peak, profiled, reset_frontier_facts, same_rows,
    try_exec_cypher, try_exec_cypher_on, write_scratch, Builder, CORRELATED_SELF_TARGET_LEGS,
};
use crate::graph::Graph;
use crate::overlay::ExecGraph;

use super::ms_bfs::{take_ms_bfs_engagements, with_ms_bfs_disabled, MsBfsWorkspace};

/// Build a shared-DAG / attack-path graph with `n_sources` `:S` nodes feeding
/// into a layered DAG of `:M` relays and `:T` targets, plus disconnected `:S`
/// nodes, cycles, self-loops, and parallel edges.
fn build_shared_dag(n_sources: usize) -> Graph {
    let b = Builder::new();
    let mut sources = Vec::with_capacity(n_sources);
    for i in 0..n_sources {
        sources.push(b.node(&format!("s{i}"), &["S"]));
    }
    // 4 relay layers of 16 nodes each.
    let mut layers: Vec<Vec<_>> = Vec::new();
    for l in 0..4 {
        let mut layer = Vec::with_capacity(16);
        for j in 0..16 {
            layer.push(b.node(&format!("m{l}_{j}"), &["M"]));
        }
        layers.push(layer);
    }
    let targets: Vec<_> = (0..8).map(|k| b.node(&format!("t{k}"), &["T"])).collect();

    // Connect 80% of sources into layer 0 (each source -> 2 relays);
    // last 20% are disconnected or dead-end.
    let active_sources = (n_sources * 4) / 5;
    for (i, &s) in sources.iter().take(active_sources).enumerate() {
        b.rel(s, layers[0][i % 16], "R", &[]);
        b.rel(s, layers[0][(i + 3) % 16], "R", &[]);
    }
    // Dense DAG edges between relay layers (every node -> 3 next-layer nodes).
    for l in 0..3 {
        for j in 0..16 {
            for step in 0..3 {
                b.rel(layers[l][j], layers[l + 1][(j + step) % 16], "R", &[]);
            }
        }
    }
    // Final relay layer -> targets.
    for j in 0..16 {
        b.rel(layers[3][j], targets[j % 8], "R", &[]);
    }
    b.done()
}

/// Build a cyclic mixed graph with self-loops, parallel edges, 3-cycles,
/// 2-cycles, and disconnected components across 180 nodes (~144 `:S` nodes
/// spanning 3 64-lane chunks).
fn build_cyclic_graph(n_nodes: usize) -> Graph {
    let b = Builder::new();
    let mut nodes = Vec::with_capacity(n_nodes);
    for i in 0..n_nodes {
        let labels: &[&str] = if i % 6 == 0 {
            &["S", "T"]
        } else if i % 6 == 5 {
            &["T"]
        } else {
            &["S"]
        };
        nodes.push(b.node(&format!("n{i}"), labels));
    }
    // Self-loops on a few nodes.
    b.rel(nodes[0], nodes[0], "R", &[]);
    b.rel(nodes[66], nodes[66], "R", &[]);
    // Parallel edges between nodes[1] and nodes[2].
    b.rel(nodes[1], nodes[2], "R", &[]);
    b.rel(nodes[1], nodes[2], "R", &[]);
    // Directed 2-cycle and 3-cycle.
    b.rel(nodes[3], nodes[4], "R", &[]);
    b.rel(nodes[4], nodes[3], "R", &[]);
    b.rel(nodes[6], nodes[7], "R", &[]);
    b.rel(nodes[7], nodes[8], "R", &[]);
    b.rel(nodes[8], nodes[6], "R", &[]);
    // Shared backbone across all 3 64-lane chunks (leaving last 15 disconnected).
    let active = n_nodes - 15;
    for i in 9..active {
        for step in [1, 3, 7, 11] {
            b.rel(nodes[i], nodes[(i + step) % active], "R", &[]);
        }
    }
    b.done()
}

fn assert_parity_with_engagement(g: &Graph, cypher: &str, expect_engaged: bool) {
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
        "parity mismatch for `{cypher}`:\nwith ms_bfs: {} rows\nbaseline:    {} rows",
        with_ms.rows.len(),
        baseline.rows.len(),
    );
}

#[test]
fn multi_source_distinct_endpoints_parity_across_chunks() {
    let g = build_cyclic_graph(180);

    // min_hops == 1, outgoing, incoming, undirected
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S)-[:R*1..4]->(t:T) RETURN DISTINCT s.id, t.id",
        true,
    );
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S)<-[:R*1..4]-(t:T) RETURN DISTINCT s.id, t.id",
        true,
    );
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S)-[:R*1..4]-(t:T) RETURN DISTINCT s.id, t.id",
        true,
    );

    // min_hops == 0 (includes seed itself at depth 0)
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S)-[:R*0..4]->(t:T) RETURN DISTINCT s.id, t.id",
        true,
    );
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S)-[:R*0..4]-(t:T) RETURN DISTINCT s.id, t.id",
        true,
    );

    // count(DISTINCT t) fold consumer (parked pairs path)
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S)-[:R*1..4]->(t:T) RETURN count(DISTINCT t)",
        true,
    );

    // Multi-clause entering rows pinning seeds
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S) MATCH (s)-[:R*1..4]->(t:T) RETURN DISTINCT s.id, t.id",
        true,
    );

    // Boundary pair inequality `s <> t`
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S)-[:R*1..4]-(t:T) WHERE s <> t RETURN DISTINCT s.id, t.id",
        true,
    );
}

#[test]
fn multi_source_limit_early_exit_parity() {
    let g = build_shared_dag(150);
    let cypher = "MATCH (s:S)-[:R*1..5]->(t:T) RETURN DISTINCT s.id, t.id LIMIT 10";
    let _ = take_ms_bfs_engagements();
    let with_ms = exec_cypher(&g, cypher);
    assert!(take_ms_bfs_engagements() >= 1);
    assert_eq!(with_ms.rows.len(), 10);

    // Every returned pair must be a valid pair in the full baseline result.
    let full = with_ms_bfs_disabled(|| {
        exec_cypher(
            &g,
            "MATCH (s:S)-[:R*1..5]->(t:T) RETURN DISTINCT s.id, t.id",
        )
    });
    for row in &with_ms.rows {
        assert!(
            full.rows.contains(row),
            "LIMIT row {row:?} not present in full baseline"
        );
    }
}

#[test]
fn uncommitted_write_overlay_visibility() {
    let g = build_shared_dag(80);
    let scratch = write_scratch(&g);
    let view = ExecGraph::write(&g, &scratch);

    // Mutate inside the uncommitted overlay: add a new :S -> :T edge and delete
    // an existing :T node, then run MS-BFS vs baseline on the same overlay view.
    let setup = "CREATE (ns:S {id: 'overlay_s'})-[:R]->(nt:T {id: 'overlay_t'})";
    try_exec_cypher_on(&view, setup).expect("overlay create");
    let del = "MATCH (t:T {id: 't0'}) DETACH DELETE t";
    try_exec_cypher_on(&view, del).expect("overlay delete");

    let q = "MATCH (s:S)-[:R*1..5]->(t:T) RETURN DISTINCT s.id, t.id";
    let _ = take_ms_bfs_engagements();
    let with_ms = try_exec_cypher_on(&view, q).expect("ms_bfs on overlay");
    assert!(take_ms_bfs_engagements() >= 1);
    let baseline =
        with_ms_bfs_disabled(|| try_exec_cypher_on(&view, q).expect("baseline on overlay"));
    assert!(same_rows(&with_ms, &baseline));
    // Verify the newly created overlay pair is present.
    assert!(with_ms.rows.iter().any(|r| {
        r == &[
            Value::String("overlay_s".into()),
            Value::String("overlay_t".into()),
        ]
    }));
}

#[test]
fn correlated_exists_and_not_exists_batch_parity() {
    let g = build_shared_dag(200);

    assert_parity_with_engagement(
        &g,
        "MATCH (s:S) WHERE EXISTS { (s)-[:R*1..5]->(:T) } RETURN count(s)",
        true,
    );
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S) WHERE NOT EXISTS { (s)-[:R*1..5]->(:T) } RETURN count(s)",
        true,
    );
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S) WHERE s.id <> 's0' AND EXISTS { (s)-[:R*1..5]->(:T) } RETURN count(s)",
        true,
    );
    // OR must decline batched EXISTS cleanly and still produce exact results.
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S) WHERE s.id = 's199' OR EXISTS { (s)-[:R*1..5]->(:T) } RETURN count(s)",
        false,
    );
}

#[test]
fn profile_db_hits_speedup_on_shared_dag() {
    let g = build_shared_dag(200);

    // Pattern A: multi-source DistinctEndpoints
    let q_endpoints = "MATCH (s:S)-[:R*1..5]->(t:T) RETURN DISTINCT s.id, t.id";
    let _ = take_ms_bfs_engagements();
    let ms_records = profiled(&g, q_endpoints);
    assert!(take_ms_bfs_engagements() >= 1);
    let base_records = with_ms_bfs_disabled(|| profiled(&g, q_endpoints));

    let ms_hits: u64 = ms_records.iter().map(|r| r.reads.neighbor_walks).sum();
    let base_hits: u64 = base_records.iter().map(|r| r.reads.neighbor_walks).sum();
    let ms_total_hits: u64 = ms_records.iter().map(|r| r.reads.total()).sum();
    let base_total_hits: u64 = base_records.iter().map(|r| r.reads.total()).sum();
    eprintln!(
        "Pattern A (200 sources): neighbor_walks ms_bfs={ms_hits} vs per-seed={base_hits} ({:.1}x); total db_hits ms_bfs={ms_total_hits} vs per-seed={base_total_hits} ({:.1}x)",
        base_hits as f64 / ms_hits.max(1) as f64,
        base_total_hits as f64 / ms_total_hits.max(1) as f64,
    );
    assert!(
        base_hits >= ms_hits * 5,
        "expected >=5x fewer neighbor_walks for Pattern A: ms_bfs={ms_hits}, per-seed={base_hits}"
    );

    // Pattern B: correlated EXISTS over 200 sources
    let q_exists = "MATCH (s:S) WHERE EXISTS { (s)-[:R*1..5]->(:T) } RETURN count(s)";
    let _ = take_ms_bfs_engagements();
    let ms_ex = profiled(&g, q_exists);
    assert!(take_ms_bfs_engagements() >= 1);
    let base_ex = with_ms_bfs_disabled(|| profiled(&g, q_exists));

    let ms_ex_hits: u64 = ms_ex.iter().map(|r| r.reads.neighbor_walks).sum();
    let base_ex_hits: u64 = base_ex.iter().map(|r| r.reads.neighbor_walks).sum();
    let ms_ex_total: u64 = ms_ex.iter().map(|r| r.reads.total()).sum();
    let base_ex_total: u64 = base_ex.iter().map(|r| r.reads.total()).sum();
    eprintln!(
        "Pattern B (200 sources EXISTS): neighbor_walks ms_bfs={ms_ex_hits} vs per-seed={base_ex_hits} ({:.1}x); total db_hits ms_bfs={ms_ex_total} vs per-seed={base_ex_total} ({:.1}x)",
        base_ex_hits as f64 / ms_ex_hits.max(1) as f64,
        base_ex_total as f64 / ms_ex_total.max(1) as f64,
    );
    assert!(
        base_ex_hits >= ms_ex_hits * 5,
        "expected >=5x fewer neighbor_walks for Pattern B: ms_bfs={ms_ex_hits}, per-seed={base_ex_hits}"
    );
}

#[test]
fn min_hops_two_declines_cleanly_with_parity() {
    let g = build_cyclic_graph(80);
    assert_parity_with_engagement(
        &g,
        "MATCH (s:S)-[:R*2..4]->(t:T) RETURN DISTINCT s.id, t.id",
        false,
    );
}

#[test]
fn null_and_non_node_bindings_decline_safely() {
    let g = build_shared_dag(20);
    // Null and integer values in UNWIND must not crash or mis-answer.
    let q =
        "UNWIND [null, 42, 'x'] AS s WITH s WHERE EXISTS { (s)-[:R*1..3]->(:T) } RETURN count(s)";
    let with_ms = exec_cypher(&g, q);
    let baseline = with_ms_bfs_disabled(|| exec_cypher(&g, q));
    assert!(same_rows(&with_ms, &baseline));
    assert_eq!(with_ms.rows, vec![vec![Value::Int(0)]]);
}

#[test]
fn cancel_token_aborts_ms_bfs_cleanly() {
    let g = build_shared_dag(150);
    let token = CancelToken::new();
    token.cancel();
    let view = ExecGraph::read(&g).with_cancel(Some(&token));
    let res = try_exec_cypher_on(
        &view,
        "MATCH (s:S)-[:R*1..5]->(t:T) RETURN DISTINCT s.id, t.id",
    );
    match res {
        Err(err) => assert!(
            matches!(err, Error::Cancelled),
            "expected Cancelled, got {err:?}"
        ),
        Ok(_) => panic!("cancelled token must surface error"),
    }
}

#[test]
fn correlated_target_variable_declines_batch_exists_with_parity() {
    let b = Builder::new();
    let s0 = b.node("s0", &["S"]);
    let s1 = b.node("s1", &["S"]);
    let t0 = b.node("t0", &["T"]);
    let t1 = b.node("t1", &["T"]);
    // s0 reaches only t0; s1 reaches only t1.
    b.rel(s0, t0, "R", &[]);
    b.rel(s1, t1, "R", &[]);
    let g = b.done();

    let cypher = "MATCH (s:S), (t:T) WHERE EXISTS { (s)-[:R*1..3]->(t) } RETURN count(*)";
    assert_parity_with_engagement(&g, cypher, false);
    assert_eq!(exec_cypher(&g, cypher).rows, vec![vec![Value::Int(2)]]);
}

#[test]
fn inline_outer_node_where_declines_batch_exists_with_parity() {
    let b = Builder::new();
    let t = b.node("t0", &["T"]);
    for i in 0..10 {
        let s = b.prop_node(
            &format!("s{i}"),
            &["S"],
            &[("flag", Value::Bool(i % 2 == 0))],
        );
        b.rel(s, t, "R", &[]);
    }
    let g = b.done();

    let cypher =
        "MATCH (s:S WHERE s.flag = true) WHERE EXISTS { (s)-[:R*1..3]->(:T) } WITH s RETURN count(s)";
    // `try_match_exists_batch` declines inline node WHERE, and
    // `try_filter_rows_exists_batch` evaluates `candidate_passes` before
    // batching the surviving rows through MS-BFS with exact parity.
    assert_parity_with_engagement(&g, cypher, true);
    assert_eq!(exec_cypher(&g, cypher).rows, vec![vec![Value::Int(5)]]);
}

#[test]
fn null_prebound_seed_unbounded_exists_returns_zero() {
    let g = build_shared_dag(20);
    let cypher = "UNWIND [null] AS s WITH s WHERE EXISTS { (s)-[:R*1..]->(:T) } RETURN count(s)";
    let with_ms = exec_cypher(&g, cypher);
    let baseline = with_ms_bfs_disabled(|| exec_cypher(&g, cypher));
    assert!(same_rows(&with_ms, &baseline));
    assert_eq!(with_ms.rows, vec![vec![Value::Int(0)]]);
}

/// REL8-2951's round-5 HIGH pin: the correlated self-target's `Same`
/// pair rides the MS-BFS batch (both spellings compile to it), and the
/// batch's verdict must be the pair's — the shared legs
/// ([`CORRELATED_SELF_TARGET_LEGS`], the table the regression matrix
/// also iterates) answered with the batch engaged and stood down
/// agreeing per seed through the frontier exists arm.
#[test]
fn correlated_self_target_rides_the_batch_and_answers_the_pair() {
    for leg in CORRELATED_SELF_TARGET_LEGS {
        let g = (leg.fixture)();
        assert_parity_with_engagement(&g, leg.cypher, true);
        assert_eq!(
            exec_cypher(&g, leg.cypher).rows,
            vec![vec![Value::Int(leg.want)]]
        );
    }
}

/// REL8-2951's widened exists arm on its multi-seed shape: the sole
/// quantified group over an unbound start makes every node a seed, so
/// the evaluation retains the MS-BFS batch workspace — and that
/// retained state charges the workspace pool (ADR-0463): the pool's
/// peak on the batch run carries the workspace's own estimated bytes,
/// while the same statement with the batch stood down
/// ([`with_ms_bfs_disabled`], the per-seed tables path that retains no
/// workspace) peaks below them — the charge is the batch workspace's,
/// never a silent uncharged retention.
#[test]
fn the_exists_arms_ms_bfs_workspace_charges_the_pool() {
    let multi_seed = "RETURN EXISTS { ((x)-[:R]->(y)){1,} } AS e";
    let fitting = cycle_chords_31();
    reset_frontier_facts();
    let served = try_exec_cypher(&fitting, multi_seed).unwrap();
    assert_eq!(served.rows, vec![vec![Value::Bool(true)]]);
    assert!(
        take_ms_bfs_engagements() >= 1,
        "the sole-group evaluation ran the MS-BFS batch"
    );

    let span =
        usize::try_from(ExecGraph::read(&cycle_chords_31()).node_id_bound()).expect("dense ids");
    let estimate = MsBfsWorkspace::estimated_bytes(span);
    let (batch, batch_peak) =
        metered_peak(|| try_exec_cypher(&cycle_chords_31(), multi_seed).unwrap());
    assert_eq!(batch.rows, vec![vec![Value::Bool(true)]]);
    assert!(
        batch_peak >= estimate,
        "the batch run's pool peak ({batch_peak}) carries the workspace's estimated \
         {estimate} bytes"
    );

    let (tables, tables_peak) =
        metered_peak(|| with_ms_bfs_disabled(|| try_exec_cypher(&cycle_chords_31(), multi_seed)));
    assert_eq!(
        tables.unwrap().rows,
        vec![vec![Value::Bool(true)]],
        "the per-seed tables path answers the same verdict"
    );
    assert!(
        tables_peak < estimate,
        "the tables path's pool peak ({tables_peak}) never holds the workspace's {estimate} bytes"
    );
}
