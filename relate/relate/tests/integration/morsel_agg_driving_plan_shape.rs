//! `PROFILE` plan-shape and differential proofs for multi-row driving tables
//! in `morsel_agg` (`WITH u MATCH (u)-...` and `UNWIND ... AS id MATCH
//! (u:Label {id: id})-...`, REL8-2223).

use crate::common;

use common::plan::{find_node, metrics, plan, served};
use common::rows::{rows, run};
use common::values::int;
use relate::{ClauseMetrics, Connection, QueryResult};

fn social_graph() -> Connection {
    let mut c = common::fixtures::connection();
    run(&mut c, "CREATE INDEX person_id FOR (p:Person) ON (p.id)");
    run(
        &mut c,
        "UNWIND range(1, 20) AS i CREATE (:Person {id: i, active: i % 2 = 0})",
    );
    // Dense 2-hop graph with self-loop on id=1 and shared middle nodes.
    run(
        &mut c,
        "MATCH (a:Person), (b:Person)
         WHERE (a.id <= 5 AND b.id >= 6 AND b.id <= 12)
            OR (a.id >= 6 AND a.id <= 12 AND b.id >= 13 AND b.id <= 20)
            OR (a.id = 1 AND b.id = 1)
         CREATE (a)-[:KNOWS]->(b)",
    );
    c
}

fn profile_expand_metrics<'a>(res: &'a QueryResult, label: &str) -> &'a ClauseMetrics {
    let tree = plan(res);
    let expand = find_node(tree, "Expand")
        .unwrap_or_else(|| panic!("{label}: expected Expand operator: {tree:?}"));
    let metrics = metrics(expand).expect("Expand metrics");
    assert!(
        metrics.kernel.is_none(),
        "{label}: Expand must not decline to walker: {expand:?}"
    );
    metrics
}

/// Multi-row `WITH u` + 2-hop ungrouped `count(*)` engages `MorselAggDegreePlan::Terminal`.
#[test]
fn multi_row_with_two_hop_ungrouped_uses_terminal_degree_plan() {
    let mut c = social_graph();
    let res = run(
        &mut c,
        "PROFILE MATCH (u:Person) WHERE u.id IN [1, 2, 3]
         WITH u
         MATCH (u)-[:KNOWS]->(b)-[:KNOWS]->(c)
         RETURN count(*) AS c",
    );
    let metrics = profile_expand_metrics(&res, "multi-row WITH 2-hop count(*)");
    assert_eq!(
        metrics.reads.hops, 0,
        "terminal hop must fold to O(1) degree"
    );
    assert!(
        metrics.db_hits < 175,
        "expected O(first-hop) db_hits < 175 paths, got {}",
        metrics.db_hits
    );
    // id=1: 7 * 8 + 7 (self-loop 1->1) = 63; id=2: 56; id=3: 56; total = 175.
    assert_eq!(res.rows, vec![vec![int(175)]]);
}

/// Multi-row `WITH u` + 2-hop grouped `RETURN u.id, count(c)` engages `MorselAggDegreePlan::Terminal`.
#[test]
fn multi_row_with_two_hop_grouped_uses_terminal_degree_plan() {
    let mut c = social_graph();
    let res = run(
        &mut c,
        "PROFILE MATCH (u:Person) WHERE u.id IN [1, 2, 3]
         WITH u
         MATCH (u)-[:KNOWS]->(b)-[:KNOWS]->(c)
         RETURN u.id AS id, count(c) AS c ORDER BY id",
    );
    let metrics = profile_expand_metrics(&res, "multi-row WITH 2-hop grouped count");
    assert_eq!(
        metrics.reads.hops, 0,
        "terminal hop must fold to O(1) degree"
    );
    assert_eq!(
        res.rows,
        vec![
            vec![int(1), int(63)],
            vec![int(2), int(56)],
            vec![int(3), int(56)],
        ]
    );
}

/// Multi-row `UNWIND` + inline `{id: id}` index seek + 2-hop `count(*)` stays off walker.
#[test]
fn multi_row_unwind_inline_prop_two_hop_stays_off_walker() {
    let mut c = social_graph();
    let res = run(
        &mut c,
        "PROFILE UNWIND [1, 2, 3, 999, null] AS id
         MATCH (u:Person {id: id})-[:KNOWS]->(b)-[:KNOWS]->(c)
         RETURN count(*) AS c",
    );
    let tree = plan(&res);
    assert!(
        served(tree).is_none(),
        "UNWIND inline-prop 2-hop count(*) must not decline to walker: {tree:?}"
    );
    assert_eq!(res.rows, vec![vec![int(175)]]);
}

/// Multi-row `UNWIND` + `WHERE u.id = id` + static filter + duplicate ids stays off walker.
#[test]
fn multi_row_unwind_where_prop_and_static_filter_stays_off_walker() {
    let mut c = social_graph();
    let res = run(
        &mut c,
        "PROFILE UNWIND [2, 2, 3] AS id
         MATCH (u:Person)-[:KNOWS]->(b)-[:KNOWS]->(c)
         WHERE u.id = id AND u.active = true
         RETURN count(*) AS c",
    );
    let tree = plan(&res);
    assert!(
        served(tree).is_none(),
        "UNWIND WHERE-prop 2-hop count(*) must not decline to walker: {tree:?}"
    );
    // id=2 is active (twice -> 2 * 56 = 112), id=3 is not active (0).
    assert_eq!(res.rows, vec![vec![int(112)]]);
}

/// Multi-row `WITH u` + 1-hop grouped `count(b)` matches exact counts.
#[test]
fn multi_row_with_one_hop_grouped_matches_exact_counts() {
    let mut c = social_graph();
    let got = rows(
        &mut c,
        "MATCH (u:Person) WHERE u.id IN [1, 2, 3]
         WITH u
         MATCH (u)-[:KNOWS]->(b)
         RETURN u.id AS id, count(b) AS c ORDER BY id",
    );
    assert_eq!(
        got,
        vec![
            vec![int(1), int(8)],
            vec![int(2), int(7)],
            vec![int(3), int(7)],
        ]
    );
}
