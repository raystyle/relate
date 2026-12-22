//! Zero-row path queries (REL8-3150): a pure read-only prefix feeding a
//! provably empty page (`LIMIT 0`, including `SKIP … LIMIT 0`, `LIMIT $zero`,
//! `WITH … LIMIT 0`, `ORDER BY … LIMIT 0`, `DISTINCT … LIMIT 0`, `RETURN *
//! LIMIT 0`, and subqueries `COUNT {}` / `EXISTS {}` / `COLLECT {}` / `CALL {}`)
//! skips upstream traversal and path materialization completely, while
//! preserving write side effects before `LIMIT 0`, validation/error semantics
//! (negative/invalid `SKIP`/`LIMIT`, static 51N23 `shortestPath((a)-[*]-(a))`),
//! aggregation over empty input, `FINISH` semantics, and workspace guards on
//! non-zero / unbounded queries.

use crate::common;

use common::plan::{find_executed_node, find_executed_nodes_where, metrics, plan};
use common::rows::{
    assert_rejected, column_names, refused, rows, run, run_with_params, scalar_one,
};
use common::values::params;
use relate::Value;

const POOL: u64 = 512 << 10;

/// An `N`-layer diamond DAG (`2N + 2` nodes, `4N` edges) with `2^N` paths
/// from `:N {id: 0}` to `:N {id: 2N + 1}` — tiny to build, impossible to hold
/// in `POOL` if materialized, and expensive to walk if traversed.
fn diamond_setup(layers: i64) -> Vec<String> {
    assert!(layers >= 2);
    let end_id = 2 * layers + 1;
    vec![
        format!("UNWIND range(0, {end_id}) AS i CREATE (:N {{id: i}})"),
        // Start node 0 -> first layer (1, 2).
        "MATCH (s:N {id: 0}), (a:N {id: 1}), (b:N {id: 2}) CREATE (s)-[:R]->(a), (s)-[:R]->(b)"
            .to_string(),
        // Each layer k in 0..layers-2 connects {2k+1, 2k+2} -> {2k+3, 2k+4}.
        format!(
            "UNWIND range(0, {last}) AS k \
             MATCH (a:N {{id: 2 * k + 1}}), (b:N {{id: 2 * k + 2}}), \
                   (c:N {{id: 2 * k + 3}}), (d:N {{id: 2 * k + 4}}) \
             CREATE (a)-[:R]->(c), (a)-[:R]->(d), (b)-[:R]->(c), (b)-[:R]->(d)",
            last = layers - 2,
        ),
        // Last layer -> end node.
        format!(
            "MATCH (a:N {{id: {a}}}), (b:N {{id: {b}}}), (e:N {{id: {end_id}}}) \
             CREATE (a)-[:R]->(e), (b)-[:R]->(e)",
            a = 2 * layers - 1,
            b = 2 * layers,
        ),
    ]
}

fn diamond_conn(layers: i64) -> (tempfile::TempDir, relate::Connection) {
    let setup = diamond_setup(layers);
    let refs: Vec<&str> = setup.iter().map(String::as_str).collect();
    common::fixtures::reopened_under(POOL, &refs)
}

#[test]
fn zero_row_path_queries_avoid_traversal_and_capacity_errors() {
    let (_dir, mut c) = diamond_conn(20);
    let zero_param = params(&[("zero", Value::Int(0)), ("skip", Value::Int(10))]);

    let queries: &[(&str, &[&str])] = &[
        // Plain varlen named path.
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT 0",
            &["p"],
        ),
        // RETURN * LIMIT 0 (star projection used to bypass CountingSink and hold every path).
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN * LIMIT 0",
            &["a", "b", "p"],
        ),
        // OPTIONAL MATCH + LIMIT 0.
        (
            "MATCH (a:N {id: 0}) OPTIONAL MATCH p = (a)-[:R*]->(b:N {id: 41}) RETURN p LIMIT 0",
            &["p"],
        ),
        // ORDER BY + LIMIT 0.
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p ORDER BY length(p) DESC LIMIT 0",
            &["p"],
        ),
        // DISTINCT + LIMIT 0.
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN DISTINCT p LIMIT 0",
            &["p"],
        ),
        // SKIP + LIMIT 0 (literal and parameterized).
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p SKIP 100 LIMIT 0",
            &["p"],
        ),
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p SKIP $skip LIMIT $zero",
            &["p"],
        ),
        // Parameterized LIMIT 0.
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT $zero",
            &["p"],
        ),
        // QPP / GPM form.
        (
            "MATCH p = (a:N {id: 0}) (()-[:R]->())+ (b:N {id: 41}) RETURN p LIMIT 0",
            &["p"],
        ),
        // Shortest-path forms with distinct endpoints.
        (
            "MATCH p = shortestPath((a:N {id: 0})-[:R*]->(b:N {id: 41})) RETURN p LIMIT 0",
            &["p"],
        ),
        (
            "MATCH p = allShortestPaths((a:N {id: 0})-[:R*]->(b:N {id: 41})) RETURN p LIMIT 0",
            &["p"],
        ),
        (
            "MATCH p = ALL SHORTEST (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT 0",
            &["p"],
        ),
        // Multi-clause read prefix (WITH between MATCH and final LIMIT 0).
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) WITH p RETURN p LIMIT 0",
            &["p"],
        ),
        // UNWIND + path MATCH + LIMIT 0.
        (
            "UNWIND range(1, 1000) AS i MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN i, p LIMIT 0",
            &["i", "p"],
        ),
        // Standalone page statement (LIMIT 0 before RETURN).
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) LIMIT 0 RETURN p",
            &["p"],
        ),
        // Aggregation with LIMIT 0 on the same RETURN returns 0 rows.
        (
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN count(p) AS c LIMIT 0",
            &["c"],
        ),
    ];

    for (q, expected_cols) in queries {
        let res = run_with_params(&mut c, q, zero_param.clone());
        assert!(res.rows.is_empty(), "expected 0 rows for: {q}");
        assert_eq!(column_names(&res), *expected_cols, "columns for: {q}");
    }
}

#[test]
fn zero_row_with_union_and_subqueries_short_circuit_correctly() {
    let (_dir, mut c) = diamond_conn(20);

    // Aggregation AFTER `WITH ... LIMIT 0` still yields its empty-input identity (0).
    assert_eq!(
        scalar_one(
            &mut c,
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) WITH p LIMIT 0 RETURN count(*) AS c"
        ),
        Value::Int(0)
    );

    // UNION with a LIMIT 0 path arm + non-empty arm returns the non-empty arm's row.
    assert_eq!(
        rows(
            &mut c,
            "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN length(p) AS v LIMIT 0 \
             UNION ALL \
             MATCH (n:N {id: 0}) RETURN n.id AS v"
        ),
        vec![vec![Value::Int(0)]]
    );

    // Expression subqueries with LIMIT 0.
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN COUNT { MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT 0 } AS c"
        ),
        Value::Int(0)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN EXISTS { MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT 0 } AS e"
        ),
        Value::Bool(false)
    );
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN COLLECT { MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT 0 } AS xs"
        ),
        Value::List(Vec::new().into())
    );

    // CALL subqueries (unscoped and scoped, named and star return) with LIMIT 0.
    assert!(rows(
        &mut c,
        "CALL () { MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT 0 } RETURN p"
    )
    .is_empty());
    assert!(rows(
        &mut c,
        "MATCH (x:N {id: 0}) \
         CALL (x) { MATCH p = (x)-[:R*]->(b:N {id: 41}) RETURN * LIMIT 0 } \
         RETURN x, p"
    )
    .is_empty());
}

#[test]
fn profile_confirms_zero_db_hits_and_zero_rows_on_short_circuited_path_queries() {
    let (_dir, mut c) = diamond_conn(20);
    let zero_param = params(&[("zero", Value::Int(0))]);

    for q in [
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT 0",
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN * LIMIT 0",
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p ORDER BY length(p) LIMIT 0",
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN DISTINCT p LIMIT 0",
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p SKIP 5 LIMIT 0",
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p LIMIT $zero",
        "MATCH p = (a:N {id: 0}) (()-[:R]->())+ (b:N {id: 41}) RETURN p LIMIT 0",
        "MATCH p = allShortestPaths((a:N {id: 0})-[:R*]->(b:N {id: 41})) RETURN p LIMIT 0",
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) WITH p RETURN p LIMIT 0",
    ] {
        let res = run_with_params(&mut c, &format!("PROFILE {q}"), zero_param.clone());
        let tree = plan(&res);
        let nonzero = find_executed_nodes_where(tree, |node| {
            metrics(node).is_some_and(|m| {
                m.db_hits > 0 || m.rows.is_some_and(|rows| rows > 0) || m.memory_bytes > 0
            })
        });
        assert!(
            nonzero.is_empty(),
            "{q}: expected zero db_hits, rows, and memory_bytes, got: {nonzero:#?}"
        );
    }

    // `WITH p LIMIT 0 RETURN count(*) AS c`: zero db_hits everywhere, zero rows
    // and zero memory on skipped/barrier nodes, and 1 output row on the final
    // aggregation node.
    let res = run(
        &mut c,
        "PROFILE MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) WITH p LIMIT 0 RETURN count(*) AS c",
    );
    assert_eq!(res.rows, vec![vec![Value::Int(0)]]);
    let tree = plan(&res);
    let nonzero_hits =
        find_executed_nodes_where(tree, |node| metrics(node).is_some_and(|m| m.db_hits > 0));
    assert!(
        nonzero_hits.is_empty(),
        "expected zero db_hits across entire plan: {nonzero_hits:#?}"
    );
    let agg = find_executed_node(tree, "EagerAggregation").expect("EagerAggregation node");
    assert_eq!(metrics(agg).unwrap().rows, Some(1));
    let non_agg_rows = find_executed_nodes_where(tree, |node| {
        node.operator != "EagerAggregation"
            && metrics(node)
                .is_some_and(|m| m.rows.is_some_and(|rows| rows > 0) || m.memory_bytes > 0)
    });
    assert!(
        non_agg_rows.is_empty(),
        "expected skipped MATCH and WITH LIMIT 0 to emit 0 rows and 0 bytes: {non_agg_rows:#?}"
    );
}

#[test]
fn write_side_effects_before_limit_zero_are_preserved() {
    let mut c = common::fixtures::connection();
    run(&mut c, "UNWIND range(1, 3) AS i CREATE (:Seed {k: i})");

    // Declaration order preserves the SET -> REMOVE and FOREACH -> DELETE chains.
    let cases: &[(&str, &str, i64)] = &[
        (
            "CREATE (n:Created {x: 1}) RETURN n LIMIT 0",
            "MATCH (n:Created) RETURN count(n) AS c",
            1,
        ),
        (
            "MATCH (s:Seed) SET s.touched = true RETURN s LIMIT 0",
            "MATCH (s:Seed) WHERE s.touched RETURN count(s) AS c",
            3,
        ),
        (
            "MERGE (m:Merged {id: 7}) RETURN m LIMIT 0",
            "MATCH (m:Merged) RETURN count(m) AS c",
            1,
        ),
        (
            "MATCH (s:Seed {k: 1}) REMOVE s.touched RETURN s LIMIT 0",
            "MATCH (s:Seed) WHERE s.touched IS NOT NULL RETURN count(s) AS c",
            2,
        ),
        (
            "WITH [10, 20] AS xs FOREACH (x IN xs | CREATE (:FromForeach {v: x})) RETURN xs LIMIT 0",
            "MATCH (n:FromForeach) RETURN count(n) AS c",
            2,
        ),
        (
            "MATCH (n:FromForeach) DELETE n RETURN n LIMIT 0",
            "MATCH (n:FromForeach) RETURN count(n) AS c",
            0,
        ),
        (
            "MATCH (s:Seed) CALL (s) { CREATE (:FromCall {k: s.k}) } RETURN s LIMIT 0",
            "MATCH (n:FromCall) RETURN count(n) AS c",
            3,
        ),
        (
            "UNWIND [1, 2] AS i CALL (i) { CREATE (:InTx {k: i}) } IN TRANSACTIONS OF 1 ROW RETURN i LIMIT 0",
            "MATCH (n:InTx) RETURN count(n) AS c",
            2,
        ),
    ];

    for &(write_q, count_q, expected) in cases {
        let res = run(&mut c, write_q);
        assert!(res.rows.is_empty(), "expected 0 rows for: {write_q}");
        assert_eq!(
            scalar_one(&mut c, count_q),
            Value::Int(expected),
            "persisted count after: {write_q}"
        );
    }

    // CREATE followed by a read-only path query + RETURN * LIMIT 0 still persists
    // CREATE while short-circuiting the path query and preserving exact columns.
    let res = run(
        &mut c,
        "CREATE (x:AfterWrite {id: 99}) WITH x MATCH p = (a:Seed)-[*]->(b:Seed) RETURN * LIMIT 0",
    );
    assert!(res.rows.is_empty());
    assert_eq!(column_names(&res), vec!["a", "b", "p", "x"]);
    assert_eq!(
        scalar_one(&mut c, "MATCH (n:AfterWrite) RETURN count(n) AS c"),
        Value::Int(1)
    );
}

#[test]
fn validation_and_static_errors_are_preserved_with_limit_zero() {
    let (_dir, mut c) = diamond_conn(20);

    // Static 51N23 on shortestPath((a)-[*]-(a)) still raises even with LIMIT 0.
    for q in [
        "MATCH p = shortestPath((a)-[*]-(a)) RETURN p LIMIT 0",
        "MATCH p = allShortestPaths((a)-[*]-(a)) RETURN p LIMIT 0",
    ] {
        assert_rejected(&mut c, q, "ShortestPathCommonEndNodes");
    }

    // Negative SKIP/LIMIT raises NegativeIntegerArgument (never Capacity or a
    // workspace-pool refusal) even over the million-path diamond.
    for q in [
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p SKIP -1 LIMIT 0",
        "MATCH (n:N {id: 0}) RETURN n LIMIT -1",
        "MATCH (n:N {id: 0}) WITH n SKIP -1 RETURN n LIMIT 0",
    ] {
        assert_rejected(&mut c, q, "NegativeIntegerArgument");
    }

    let neg = params(&[("neg", Value::Int(-1)), ("zero", Value::Int(0))]);
    for q in [
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN p SKIP $neg LIMIT $zero",
        "MATCH (n:N {id: 0}) WITH n SKIP $neg RETURN n LIMIT $zero",
    ] {
        let rendered = refused(&mut c, q, neg.clone()).to_string();
        assert!(
            rendered.contains("NegativeIntegerArgument"),
            "{q}: expected NegativeIntegerArgument, got: {rendered}"
        );
    }

    // Invalid path selector count parameter still raises NegativeIntegerArgument.
    let bad_k = params(&[("k", Value::Int(-1))]);
    let selector_q = "MATCH ANY $k (a:N {id: 0})-[:R*]->(b:N {id: 41}) RETURN a LIMIT 0";
    let rendered = refused(&mut c, selector_q, bad_k).to_string();
    assert!(
        rendered.contains("NegativeIntegerArgument")
            && rendered.contains("path selector count must be positive"),
        "{selector_q}: expected NegativeIntegerArgument selector error, got: {rendered}"
    );
}

#[test]
fn nonzero_and_unbounded_path_queries_still_enforce_workspace_guard() {
    // 16 layers => 2^16 = 65,536 paths (~32 MiB >> 512 KiB pool), fast to hit
    // the pool ceiling in debug builds while still refusing unbounded materialization.
    let (_dir, mut c) = diamond_conn(16);

    // Unbounded path materialization is still refused by the workspace pool.
    common::rows::refused_workspace_limit(
        &mut c,
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 33}) RETURN p",
    );

    // Non-zero LIMIT > 0 still runs and returns exact rows.
    let one = rows(
        &mut c,
        "MATCH p = (a:N {id: 0})-[:R*]->(b:N {id: 33}) RETURN length(p) AS len LIMIT 1",
    );
    assert_eq!(one, vec![vec![Value::Int(17)]]);
}
