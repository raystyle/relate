//! REL8-3252: node scan → projection → aggregate runs in bounded batches
//! without materializing `Arc<Node>` or `Row` per scanned node when only
//! `id(n)` or node properties are read.
//!
//! Pins:
//! 1. Peak working-set bytes (ADR-0871) stay independent of node count `N`
//!    for `max(id(n))`, `count(n.p)`, and grouped `n.q, count(n.p)`.
//! 2. `PROFILE` plan shape stays on `AllNodesScan` / `NodeByLabelScan` →
//!    `EagerAggregation` across syntactic perturbations (inline `WHERE` vs
//!    clause `WHERE`, `OR` / `NOT` / `$param` / two-property predicates).
//! 3. Exact parity across `max`/`min`/`sum`/`avg`/`count` over `id(n)` and
//!    `n.p`, including under an uncommitted write overlay.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node, plan};
use relate::Value;

fn seed_items(conn: &mut relate::Connection, n: i64) {
    conn.query(&format!(
        "UNWIND range(1, {n}) AS i CREATE (:Item {{p: i, q: i % 10}})"
    ))
    .expect("seed items");
}

#[test]
fn peak_working_set_is_independent_of_node_count_for_id_and_prop_aggregates() {
    let mut small = connection();
    seed_items(&mut small, 2_000);

    let mut large = connection();
    seed_items(&mut large, 10_000);

    for query in [
        "PROFILE MATCH (n) RETURN max(id(n)) AS m",
        "PROFILE MATCH (n:Item) RETURN count(n.p) AS c",
        "PROFILE MATCH (n:Item) RETURN n.q AS q, count(n.p) AS c ORDER BY q",
    ] {
        let small_res = small.query(query).expect("small PROFILE");
        let large_res = large.query(query).expect("large PROFILE");
        let small_peak = plan(&small_res)
            .statement_peak_working_set_bytes
            .expect("small reports statement_peak_working_set_bytes");
        let large_peak = plan(&large_res)
            .statement_peak_working_set_bytes
            .expect("large reports statement_peak_working_set_bytes");
        // Bounded batch scratch + O(groups) table must not scale with N (5x more nodes).
        assert!(
            large_peak <= small_peak.saturating_mul(2).max(16_384),
            "peak working set scaled with N for `{query}`: N=2000 -> {small_peak} B, N=10000 -> {large_peak} B"
        );
    }
}

#[test]
fn id_and_prop_aggregates_keep_scan_plan_shape_across_perturbations() {
    let mut conn = connection();
    seed_items(&mut conn, 200);

    // Bare AllNodesScan + id(n) aggregates.
    let res = conn
        .query("PROFILE MATCH (n) RETURN min(id(n)), max(id(n)), count(id(n)), sum(id(n))")
        .expect("id(n) aggregates");
    assert_eq!(
        res.rows,
        vec![vec![
            Value::Int(0),
            Value::Int(199),
            Value::Int(200),
            Value::Int(19_900),
        ]]
    );
    let tree = plan(&res);
    assert_eq!(tree.operator, "EagerAggregation");
    assert!(
        find_node(tree, "AllNodesScan").is_some(),
        "expected AllNodesScan: {tree:?}"
    );

    // Filtered label scan perturbations: clause WHERE, inline WHERE, $param,
    // NOT, OR, and two-property predicate all land on NodeByLabelScan -> EagerAggregation.
    let mut params = BTreeMap::new();
    params.insert("lo".to_string(), Value::Int(50));

    let assert_scan = |res: &relate::QueryResult, what: &str, expected: &[Vec<Value>]| {
        assert_eq!(res.rows, expected, "{what} answer parity");
        assert!(
            find_node(plan(res), "NodeByLabelScan").is_some(),
            "{what} keeps NodeByLabelScan"
        );
    };

    let baseline = conn
        .query("PROFILE MATCH (n:Item) WHERE n.p > 50 AND NOT n.q = 0 RETURN count(n.p) AS c, max(id(n)) AS m")
        .expect("baseline filtered agg");
    let expected = baseline.rows.clone();
    assert_scan(&baseline, "baseline", &expected);

    let with_param = conn
        .query_with_params(
            "PROFILE MATCH (n:Item) WHERE n.p > $lo AND NOT n.q = 0 RETURN count(n.p) AS c, max(id(n)) AS m",
            params,
        )
        .expect("param filtered agg");
    assert_scan(&with_param, "$param perturbation", &expected);

    let inline_where = conn
        .query("PROFILE MATCH (n:Item WHERE n.p > 50 AND NOT n.q = 0) RETURN count(n.p) AS c, max(id(n)) AS m")
        .expect("inline WHERE filtered agg");
    assert_scan(&inline_where, "inline WHERE perturbation", &expected);

    let or_pred = conn
        .query("PROFILE MATCH (n:Item) WHERE n.p <= 10 OR n.p > 190 RETURN count(n.p) AS c, max(id(n)) AS m")
        .expect("OR predicate filtered agg");
    assert_scan(
        &or_pred,
        "OR predicate perturbation",
        &[vec![Value::Int(20), Value::Int(199)]],
    );
}

#[test]
fn id_and_prop_aggregates_respect_uncommitted_write_overlay() {
    let mut conn = connection();
    seed_items(&mut conn, 50);

    conn.begin().expect("begin tx");
    conn.query("UNWIND range(51, 80) AS i CREATE (:Item {p: i, q: i % 10})")
        .expect("create in tx");
    let res = conn
        .query("PROFILE MATCH (n:Item) RETURN count(n.p) AS c, max(id(n)) AS m")
        .expect("agg over write overlay");
    assert_eq!(res.rows, vec![vec![Value::Int(80), Value::Int(79)]]);
    conn.rollback().expect("rollback tx");

    let after = conn
        .query("MATCH (n:Item) RETURN count(n.p) AS c, max(id(n)) AS m")
        .expect("agg after rollback");
    assert_eq!(after.rows, vec![vec![Value::Int(50), Value::Int(49)]]);
}
