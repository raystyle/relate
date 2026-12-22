//! `EXPLAIN` parity tests for planner-owned cost-based `MatchStrategy` selection (ADR-0737).

use std::collections::BTreeMap;

use crate::common;
use relate::{PlanNode, Value};

/// The strategy prefix, read from its one home.
use common::plan::STRATEGY_PREFIX;

/// The plan's strategy-bearing MATCH detail lines, pre-order — the
/// readable form the assertions' failure messages dump, collected
/// through the family's predicate protocol.
fn match_details(root: &PlanNode) -> Vec<&str> {
    common::plan::find_nodes_where(root, |node| node.details.contains(STRATEGY_PREFIX))
        .into_iter()
        .map(|node| node.details.as_str())
        .collect()
}

/// Whether the plan's MATCH details carry `strategy` — the one
/// conditional both EXPLAIN tests assert through: the family's
/// predicate probe, the prefix read from its one home.
fn has_strategy(root: &PlanNode, strategy: &str) -> bool {
    let needle = format!("{STRATEGY_PREFIX}{strategy}");
    common::plan::find_node_where(root, |node| node.details.contains(&needle)).is_some()
}

fn seed_shape_a(conn: &mut relate::Connection) {
    conn.query("CREATE INDEX interest_name FOR (i:Interest) ON (i.name)")
        .unwrap();
    conn.query("UNWIND range(0, 499) AS id CREATE (:Person {id: id, name: 'p_' + toString(id)})")
        .unwrap();
    conn.query(
        "MATCH (p:Person) \
         UNWIND [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] AS offset \
         MATCH (q:Person {id: (p.id + offset * 7) % 500}) \
         CREATE (p)-[:KNOWS]->(q)",
    )
    .unwrap();
    conn.query(
        "UNWIND range(0, 49) AS id \
         CREATE (:Interest {id: id, name: CASE WHEN id = 0 THEN 'Rust' ELSE 'topic_' + toString(id) END})",
    )
    .unwrap();
    conn.query(
        "MATCH (p:Person) \
         WITH p, CASE WHEN p.id < 10 THEN 0 ELSE 1 + (p.id % 49) END AS iid \
         MATCH (i:Interest {id: iid}) \
         CREATE (p)-[:HAS_INTEREST]->(i)",
    )
    .unwrap();
}

fn seed_shape_b(conn: &mut relate::Connection) {
    conn.query("CREATE INDEX person_name FOR (p:Person) ON (p.name)")
        .unwrap();
    conn.query(
        "UNWIND range(0, 499) AS id \
         CREATE (:Person {id: id, name: CASE WHEN id = 0 THEN 'Alice' ELSE 'p_' + toString(id) END})",
    )
    .unwrap();
    seed_person_ring(conn, 500);
    conn.query(
        "UNWIND range(0, 499) AS id \
         CREATE (:Interest {id: id, name: 'topic_' + toString(id)})",
    )
    .unwrap();
    conn.query(
        "MATCH (p:Person) \
         UNWIND [0, 1, 2, 3] AS k \
         MATCH (i:Interest {id: (p.id + k) % 500}) \
         CREATE (p)-[:HAS_INTEREST]->(i)",
    )
    .unwrap();
}

/// The `KNOWS` ring the shapes in this file share: every `Person` knows
/// the next two ids around a ring of `people` — seed_shape_b's 500-node
/// ring and the WCOJ test's 20-node cycle are one argument apart.
fn seed_person_ring(conn: &mut relate::Connection, people: i64) {
    common::rows::run_with_params(
        conn,
        "MATCH (p:Person) \
         UNWIND [1, 2] AS offset \
         MATCH (q:Person {id: (p.id + offset) % $people}) \
         CREATE (p)-[:KNOWS]->(q)",
        common::values::params(&[("people", common::values::int(people))]),
    );
}

#[test]
fn explain_reports_junction_split_vs_frontier_nfa_and_perturbations() {
    let mut conn_a = common::fixtures::connection();
    seed_shape_a(&mut conn_a);

    let clause_where =
        "EXPLAIN MATCH (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest) \
                        WHERE i.name = 'Rust' RETURN p, i";
    let inline_where =
        "EXPLAIN MATCH (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'}) \
         RETURN p, i";
    let param_where =
        "EXPLAIN MATCH (p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest) \
                       WHERE i.name = $topic RETURN p, i";

    // The three syntactic perturbations of one statement (clause
    // `WHERE`, inline `WHERE`, `$param`) assert once: a fourth
    // perturbation is one more list row.
    let params = BTreeMap::from([("topic".to_string(), Value::String("Rust".into()))]);
    for (q, params) in [
        (clause_where, BTreeMap::new()),
        (inline_where, BTreeMap::new()),
        (param_where, params),
    ] {
        let res = conn_a.query_with_params(q, params).unwrap();
        let tree = common::plan::plan(&res);
        assert!(
            has_strategy(tree, "HashJoinJunctionSplit"),
            "expected HashJoinJunctionSplit in EXPLAIN details for {q}, got {:?}",
            match_details(tree)
        );
    }

    // Flipped cardinalities (Shape B): tiny anchored Person + 500 unselective Interests.
    let mut conn_b = common::fixtures::connection();
    seed_shape_b(&mut conn_b);
    let q_b = "EXPLAIN MATCH (p:Person {name: 'Alice'})-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest) \
               RETURN p, i";
    let res_b = conn_b.query(q_b).unwrap();
    let tree_b = common::plan::plan(&res_b);
    assert!(
        has_strategy(tree_b, "FrontierNfa"),
        "expected FrontierNfa in EXPLAIN details for Shape B, got {:?}",
        match_details(tree_b)
    );
}

#[test]
fn explain_reports_cross_clause_hash_join_vs_morsel_pipeline() {
    let mut conn_a = common::fixtures::connection();
    seed_shape_a(&mut conn_a);

    let q_a = "EXPLAIN MATCH (p:Person) WITH p \
               MATCH (p)-[:HAS_INTEREST]->(i:Interest) WHERE i.name = 'Rust' \
               RETURN count(p) AS c";
    let res_a = conn_a.query(q_a).unwrap();
    let tree_a = common::plan::plan(&res_a);
    assert!(
        has_strategy(tree_a, "HashJoinCrossClause"),
        "expected HashJoinCrossClause in EXPLAIN details for Shape A, got {:?}",
        match_details(tree_a)
    );

    let mut conn_b = common::fixtures::connection();
    seed_shape_b(&mut conn_b);
    let q_b = "EXPLAIN MATCH (p:Person) WITH p LIMIT 2 \
               MATCH (p)-[:HAS_INTEREST]->(i:Interest) \
               RETURN count(i) AS c";
    let res_b = conn_b.query(q_b).unwrap();
    let tree_b = common::plan::plan(&res_b);
    assert!(
        !has_strategy(tree_b, "HashJoinCrossClause"),
        "expected no HashJoinCrossClause in EXPLAIN details for Shape B, got {:?}",
        match_details(tree_b)
    );
    assert!(
        has_strategy(tree_b, "MorselPipeline"),
        "expected MorselPipeline in EXPLAIN details for Shape B, got {:?}",
        match_details(tree_b)
    );
}

#[test]
fn explain_reports_wcoj_intersect_on_cyclic_patterns_and_perturbations() {
    let mut conn = common::fixtures::connection();
    common::rows::run(
        &mut conn,
        "UNWIND range(0, 19) AS id CREATE (:Person {id: id, name: 'p_' + toString(id)})",
    );
    seed_person_ring(&mut conn, 20);

    // The syntactic perturbations of the cyclic pattern (bare triangle,
    // comma-separated, inline `WHERE`, clause `WHERE`, two-path diamond,
    // `$param`) assert once through the family probe: the next
    // perturbation is one more list row.
    for (q, params) in [
        (
            "EXPLAIN MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN count(*)",
            BTreeMap::new(),
        ),
        (
            "EXPLAIN MATCH (a:Person)-[:KNOWS]->(b:Person), (b)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(c) RETURN count(*)",
            BTreeMap::new(),
        ),
        (
            "EXPLAIN MATCH (a:Person {name: 'p_0'})-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) RETURN a, b, c",
            BTreeMap::new(),
        ),
        (
            "EXPLAIN MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) WHERE a.name = 'p_0' RETURN a, b, c",
            BTreeMap::new(),
        ),
        (
            "EXPLAIN MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person), (a)-[:KNOWS]->(d:Person)-[:KNOWS]->(c) RETURN count(*)",
            BTreeMap::new(),
        ),
        (
            "EXPLAIN MATCH (a:Person)-[:KNOWS]->(b:Person)-[:KNOWS]->(c:Person)-[:KNOWS]->(a) \
             WHERE a.name = $who RETURN a, b, c",
            common::values::params(&[("who", common::values::string("p_0"))]),
        ),
        (
            "EXPLAIN MATCH (a:Person)-[:KNOWS]->(b:Person) \
             MATCH (b)-[:KNOWS]->(c:Person) \
             MATCH (c)-[:KNOWS]->(a) RETURN count(*)",
            BTreeMap::new(),
        ),
        (
            "PROFILE MATCH (a:Person) \
             MATCH (a)-[:KNOWS]->(b:Person) \
             MATCH (b)-[:KNOWS]->(c:Person) \
             MATCH (c)-[:KNOWS]->(a) RETURN count(*)",
            BTreeMap::new(),
        ),
    ] {
        let res = common::rows::run_with_params(&mut conn, q, params);
        let tree = common::plan::plan(&res);
        assert!(
            has_strategy(tree, "WcojIntersect"),
            "expected WcojIntersect in EXPLAIN/PROFILE details for {q}, got {:?}",
            match_details(tree)
        );
    }
}
