//! REL8-3358:
//! 1. Planner rewrite `MATCH (u:L) OPTIONAL MATCH (u)-[k:R]->(:T) WITH u, count(k)`
//!    -> `MATCH (u:L) WITH u, COUNT { MATCH (u)-[k:R]->(:T) }` eliminates the
//!    `O(|L|)` `GroupTable` and streams in constant-size morsel batches.
//! 2. `PROFILE ... UNION ...` with admission (`--concurrent-logical-workspace-limit`)
//!    must round-trip `StatementPeakWorkingSetBytes` through `plan_wire` without
//!    panicking on the metric-less `Union` root.

use std::collections::BTreeMap;

use crate::common;

use common::fixtures::connection;
use common::plan::{find_node, plan};
use relate::{query_result_to_wire, Database, OpenOptions, Value};
use relate_model::wire::plan_keys;

fn seed_users(conn: &mut relate::Connection) {
    conn.query("CREATE INDEX user_id FOR (u:User) ON (u.ID)")
        .unwrap();
    conn.query(
        "UNWIND range(1, 200) AS i \
         CREATE (:User {ID: i, active: i % 2 = 0, age: 18 + (i % 40)})",
    )
    .unwrap();
    // Users 1..=50 have 1 outgoing KNOWS; users 1..=20 have a second KNOWS (degree 2);
    // users 51..=200 have degree 0.
    conn.query(
        "MATCH (a:User), (b:User) \
         WHERE a.ID <= 50 AND b.ID = a.ID + 1 \
         CREATE (a)-[:KNOWS {w: a.ID}]->(b)",
    )
    .unwrap();
    conn.query(
        "MATCH (a:User), (b:User) \
         WHERE a.ID <= 20 AND b.ID = a.ID + 2 \
         CREATE (a)-[:KNOWS {w: a.ID * 2}]->(b)",
    )
    .unwrap();
}

#[test]
fn optional_match_degree_histogram_rewrites_to_streaming_count_subquery_across_perturbations() {
    let mut conn = connection();
    seed_users(&mut conn);

    // Base Pokec q46 shape.
    let q_base = "PROFILE MATCH (u:User) \
                  OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
                  WITH u, count(k) AS degree \
                  RETURN degree, count(*) AS users \
                  ORDER BY users DESC, degree LIMIT 15";
    let base = conn.query(q_base).unwrap();
    assert_eq!(
        base.rows,
        vec![
            vec![Value::Int(0), Value::Int(150)],
            vec![Value::Int(1), Value::Int(30)],
            vec![Value::Int(2), Value::Int(20)],
        ]
    );
    let root = plan(&base);
    assert!(
        find_node(root, "Optional(Expand)").is_none(),
        "q46 must rewrite OPTIONAL MATCH away: {root:#?}"
    );
    assert!(
        find_node(root, "Projection").is_some(),
        "q46 must stream through Projection(COUNT {{ ... }}): {root:#?}"
    );

    // Perturbation 1: inline WHERE vs clause WHERE on anchor node.
    let q_inline = "PROFILE MATCH (u:User WHERE u.active = true) \
                    OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
                    WITH u, count(k) AS degree \
                    RETURN degree, count(*) AS users ORDER BY degree";
    let q_clause = "PROFILE MATCH (u:User) WHERE u.active = true \
                    OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
                    WITH u, count(k) AS degree \
                    RETURN degree, count(*) AS users ORDER BY degree";
    let r_inline = conn.query(q_inline).unwrap();
    let r_clause = conn.query(q_clause).unwrap();
    assert_eq!(r_inline.rows, r_clause.rows);
    assert!(find_node(plan(&r_inline), "Optional(Expand)").is_none());
    assert!(find_node(plan(&r_clause), "Optional(Expand)").is_none());

    // Perturbation 2: parameter vs literal in WHERE.
    let q_lit = "PROFILE MATCH (u:User) WHERE u.age >= 30 \
                 OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
                 WITH u, count(k) AS degree \
                 RETURN degree, count(*) AS users ORDER BY degree";
    let q_param = "PROFILE MATCH (u:User) WHERE u.age >= $min_age \
                   OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
                   WITH u, count(k) AS degree \
                   RETURN degree, count(*) AS users ORDER BY degree";
    let r_lit = conn.query(q_lit).unwrap();
    let r_param = conn
        .query_with_params(
            q_param,
            BTreeMap::from([("min_age".to_string(), Value::Int(30))]),
        )
        .unwrap();
    assert_eq!(r_lit.rows, r_param.rows);
    assert!(find_node(plan(&r_lit), "Optional(Expand)").is_none());
    assert!(find_node(plan(&r_param), "Optional(Expand)").is_none());

    // Perturbation 3: WHERE inside OPTIONAL MATCH.
    let q_opt_where = "PROFILE MATCH (u:User) \
                       OPTIONAL MATCH (u)-[k:KNOWS]->(v:User) WHERE v.active = true \
                       WITH u, count(k) AS degree \
                       RETURN degree, count(*) AS users ORDER BY degree";
    let r_opt_where = conn.query(q_opt_where).unwrap();
    assert!(find_node(plan(&r_opt_where), "Optional(Expand)").is_none());
    let expected_opt_where = conn
        .query(
            "MATCH (u:User) \
             WITH u, COUNT { MATCH (u)-[:KNOWS]->(v:User) WHERE v.active = true } AS degree \
             RETURN degree, count(*) AS users ORDER BY degree",
        )
        .unwrap();
    assert_eq!(r_opt_where.rows, expected_opt_where.rows);

    // Perturbation 4: counting the fresh target node variable `count(v)` instead of `count(k)`.
    let q_count_v = "PROFILE MATCH (u:User) \
                     OPTIONAL MATCH (u)-[:KNOWS]->(v:User) \
                     WITH u, count(v) AS degree \
                     RETURN degree, count(*) AS users ORDER BY users DESC, degree LIMIT 15";
    let r_count_v = conn.query(q_count_v).unwrap();
    assert_eq!(r_count_v.rows, base.rows);
    assert!(find_node(plan(&r_count_v), "Optional(Expand)").is_none());
}

#[test]
fn optional_match_count_rewrite_declines_unsound_shapes() {
    let mut conn = connection();
    seed_users(&mut conn);

    // count(*) counts the NULL-extended row as 1, NOT 0 -> must NOT rewrite.
    let star = conn
        .query(
            "MATCH (u:User) WHERE u.ID = 150 \
             OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
             WITH u, count(*) AS c RETURN c",
        )
        .unwrap();
    assert_eq!(star.rows, vec![vec![Value::Int(1)]]);

    // No `u` grouping key -> aggregates across all users into 1 row.
    let total = conn
        .query(
            "MATCH (u:User) \
             OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
             WITH count(k) AS total RETURN total",
        )
        .unwrap();
    assert_eq!(total.rows, vec![vec![Value::Int(70)]]);

    // Preceding MATCH with >1 multiplicity for `u` -> must NOT rewrite.
    let multi = conn
        .query(
            "MATCH (:User)-[:KNOWS]->(u:User) WHERE u.ID = 3 \
             OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
             WITH u, count(k) AS c RETURN c",
        )
        .unwrap();
    // User 3 has 2 incoming KNOWS (from 1 and 2) and 2 outgoing KNOWS -> 2 * 2 = 4.
    assert_eq!(multi.rows, vec![vec![Value::Int(4)]]);

    // Additional aggregate `sum(k.w)` -> must NOT rewrite.
    let with_sum = conn
        .query(
            "MATCH (u:User) WHERE u.ID = 1 \
             OPTIONAL MATCH (u)-[k:KNOWS]->(:User) \
             WITH u, count(k) AS c, sum(k.w) AS s RETURN c, s",
        )
        .unwrap();
    assert_eq!(with_sum.rows, vec![vec![Value::Int(2), Value::Int(3)]]);
}

#[test]
fn profile_union_with_admission_roundtrips_plan_wire_without_panicking() {
    let opts = OpenOptions {
        concurrent_logical_workspace_limit: Some(64 * 1024 * 1024),
        ..Default::default()
    };
    let db = Database::open_with(":memory:", opts).unwrap();
    let mut conn = db.connect().unwrap();
    seed_users(&mut conn);

    // Pokec q41 shape under PROFILE with workspace admission on.
    let res = conn
        .query(
            "PROFILE MATCH (:User {ID: 1})-[:KNOWS]->(f:User) RETURN f.ID AS id \
             UNION \
             MATCH (:User {ID: 2})-[:KNOWS]->(f:User) RETURN f.ID AS id",
        )
        .unwrap();
    assert_eq!(res.rows.len(), 3);
    let root = plan(&res);
    assert_eq!(root.operator, "Union");
    assert!(root.token_estimate.is_some());
    assert!(root.statement_peak_working_set_bytes.is_some());

    // Round-trip through the wire envelope path used by `--mode envelope` (plan_wire).
    let envelope = query_result_to_wire(&res).expect("wire envelope succeeds without panic");
    assert!(
        envelope["plan"]["statement_peak_working_set_bytes"]
            .as_i64()
            .is_some(),
        "Union PROFILE root must carry statement_peak_working_set_bytes: {}",
        envelope["plan"]
    );
    let wire_val = root.to_value();
    let Value::Map(map) = &wire_val else {
        panic!("plan value is a map");
    };
    assert_eq!(
        map.get("operatorType"),
        Some(&Value::String("Union".into()))
    );
    let Value::Map(args) = map.get("args").expect("args") else {
        panic!("args is a map");
    };
    assert!(args.contains_key(plan_keys::PEAK_LOGICAL_BYTES));
    assert!(args.contains_key(plan_keys::STATEMENT_PEAK_WORKING_SET_BYTES));
}
