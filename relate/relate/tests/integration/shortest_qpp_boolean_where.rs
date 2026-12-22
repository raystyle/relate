//! Integration regression test for GitHub issue #1741 (REL8-3369):
//! 1-hop QPP `SHORTEST 1` with `WHERE NOT x.bad` / `WHERE x.bad = false`
//! across all four syntactic forms on a 24x24 grid, plus PROFILE `hops`
//! and `db_hits` accounting on `shortest_route`.

use crate::common;

use common::fixtures::connection;
use common::plan::{plan, tree_metric};
use relate::Value;

fn build_grid(conn: &mut relate::Connection, size: i64) {
    // 24x24 grid: (r, c) -> (r+1, c) and (r, c+1), with every node marked bad=false
    // except a few interior obstacles not blocking the shortest Manhattan path.
    conn.query(&format!(
        "UNWIND range(0, {max}) AS r \
         UNWIND range(0, {max}) AS c \
         CREATE (:Cell {{r: r, c: c, bad: (r = 5 AND c = 5) OR (r = 12 AND c = 12)}})",
        max = size - 1
    ))
    .unwrap();
    conn.query(
        "MATCH (a:Cell), (b:Cell) \
         WHERE (b.r = a.r + 1 AND b.c = a.c) OR (b.r = a.r AND b.c = a.c + 1) \
         CREATE (a)-[:STEP]->(b)",
    )
    .unwrap();
}

#[test]
fn shortest_1_qpp_boolean_where_forms_all_finish_and_report_profile_hops() {
    let mut conn = connection();
    build_grid(&mut conn, 24);

    // The four syntactic forms from issue #1741:
    // A: inline node WHERE with `= false`
    // B: QPP-level WHERE with `= false`
    // C: inline node WHERE with `NOT x.bad`
    // D: QPP-level WHERE with `NOT x.bad`
    let forms = [
        (
            "Form A (inline x.bad = false)",
            "MATCH p = SHORTEST 1 (a:Cell {r: 0, c: 0}) \
             ((x:Cell WHERE x.bad = false)-[:STEP]->(y:Cell))+ \
             (b:Cell {r: $k, c: $k}) RETURN length(p) AS len",
        ),
        (
            "Form B (QPP WHERE x.bad = false)",
            "MATCH p = SHORTEST 1 (a:Cell {r: 0, c: 0}) \
             ((x:Cell)-[:STEP]->(y:Cell) WHERE x.bad = false)+ \
             (b:Cell {r: $k, c: $k}) RETURN length(p) AS len",
        ),
        (
            "Form C (inline NOT x.bad)",
            "MATCH p = SHORTEST 1 (a:Cell {r: 0, c: 0}) \
             ((x:Cell WHERE NOT x.bad)-[:STEP]->(y:Cell))+ \
             (b:Cell {r: $k, c: $k}) RETURN length(p) AS len",
        ),
        (
            "Form D (QPP WHERE NOT x.bad)",
            "MATCH p = SHORTEST 1 (a:Cell {r: 0, c: 0}) \
             ((x:Cell)-[:STEP]->(y:Cell) WHERE NOT x.bad)+ \
             (b:Cell {r: $k, c: $k}) RETURN length(p) AS len",
        ),
    ];

    for k in [11_i64, 23_i64] {
        let expected_len = 2 * k;
        let mut params = std::collections::BTreeMap::new();
        params.insert("k".to_string(), Value::Int(k));
        for (label, query) in forms {
            let profiled = conn
                .query_with_params(&format!("PROFILE {query}"), params.clone())
                .unwrap_or_else(|e| panic!("{label} at k={k} failed: {e}"));
            assert_eq!(profiled.rows.len(), 1, "{label} at k={k} must return 1 row");
            assert_eq!(
                profiled.rows[0][0],
                Value::Int(expected_len),
                "{label} at k={k} must find shortest length {expected_len}"
            );
            let tree = plan(&profiled);
            let hops = tree_metric(tree, |m| m.reads.hops);
            let db_hits = tree_metric(tree, |m| m.db_hits);
            assert!(
                hops > 0,
                "{label} at k={k} must report PROFILE hops > 0, got 0: {tree:?}"
            );
            assert!(
                db_hits > 0,
                "{label} at k={k} must report PROFILE db_hits > 0, got 0: {tree:?}"
            );
        }
    }
}
