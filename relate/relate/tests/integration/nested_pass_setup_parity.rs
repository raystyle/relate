//! Nested body per-pass setup parity tests (REL8-3337):
//!
//! Covers naked `CALL` imports (explicit, duplicate, wildcard `WITH *`, union
//! arms with distinct imports), closed-expression parameter isolation across
//! statements (`$p + 1`), `COLLECT` / `WHEN` / `NEXT`, `ORDER BY` parked-name
//! collisions, and `ZeroRowSkipPlan` `LIMIT 0` / `LIMIT $zero` `PROFILE`
//! assertions.

use std::collections::BTreeMap;

use super::common::fixtures::connection;
use super::common::plan::{plan, tree_metric};
use super::common::rows::{count, run, run_with_params};
use relate::Value;

#[test]
fn naked_call_imports_cover_explicit_star_and_union_arms() {
    let mut conn = connection();

    // Explicit bare import.
    let res = conn
        .query("UNWIND [1, 2, 3] AS x CALL { WITH x RETURN x * 10 AS y } RETURN sum(y) AS s")
        .unwrap();
    assert_eq!(res.rows, vec![vec![Value::Int(60)]]);

    // Wildcard `WITH *` import brings every outer binding in.
    let star = conn
        .query(
            "UNWIND [1, 2] AS a WITH a, a + 5 AS b \
             CALL { WITH * RETURN a + b AS c } RETURN sum(c) AS s",
        )
        .unwrap();
    assert_eq!(star.rows, vec![vec![Value::Int(16)]]);

    // Union arms with different leading imports stay isolated per arm.
    let union = conn
        .query(
            "WITH 10 AS a, 20 AS b \
             CALL { WITH a RETURN a AS v UNION ALL WITH b RETURN b AS v } \
             RETURN sum(v) AS s",
        )
        .unwrap();
    assert_eq!(union.rows, vec![vec![Value::Int(30)]]);
}

#[test]
fn closed_item_parameter_and_parked_order_key_parity_across_nested_passes() {
    let mut conn = connection();

    // Two statements with different `$p` on a closed `$p + 1` item inside CALL.
    let q = "UNWIND [1, 2] AS x CALL (x) { RETURN $p + 1 AS c, x + 1 AS y } RETURN sum(c + y) AS s";
    let p1 = BTreeMap::from([("p".to_string(), Value::Int(10))]);
    let p2 = BTreeMap::from([("p".to_string(), Value::Int(100))]);
    assert_eq!(
        run_with_params(&mut conn, q, p1).rows,
        vec![vec![Value::Int(27)]]
    );
    assert_eq!(
        run_with_params(&mut conn, q, p2).rows,
        vec![vec![Value::Int(207)]]
    );

    // COLLECT + WHEN/ELSE + ORDER BY parked-name collision (`__ord_0`).
    let when_collect = conn
        .query(
            "CYPHER 25 UNWIND [1, 2, 3, 4] AS i \
             CALL (i) { \
               WHEN i % 2 = 0 THEN { RETURN i AS __ord_0, i + 10 AS v ORDER BY i + 2 } \
               ELSE { RETURN i AS __ord_0, COLLECT { RETURN i * 2 }[0] AS v } \
             } \
             RETURN sum(v) AS s",
        )
        .unwrap();
    assert_eq!(when_collect.rows, vec![vec![Value::Int(34)]]);
}

#[test]
fn zero_row_skip_plan_preserves_limit_zero_and_param_zero_profile_bounds() {
    let mut conn = connection();
    run(
        &mut conn,
        "UNWIND range(1, 200) AS i CREATE (:Item {id: i})",
    );

    // Literal `LIMIT 0` skips the MATCH prefix (0 db hits on the scan).
    let lit = conn
        .query("PROFILE MATCH (n:Item) RETURN n.id LIMIT 0")
        .unwrap();
    assert!(lit.rows.is_empty());
    assert_eq!(tree_metric(plan(&lit), |m| m.db_hits), 0);

    // Parameterized `LIMIT $zero` also stays on the full ZeroRowSkipPlan path.
    let params = BTreeMap::from([("zero".to_string(), Value::Int(0))]);
    let param_res = run_with_params(
        &mut conn,
        "PROFILE MATCH (n:Item) RETURN n.id LIMIT $zero",
        params,
    );
    assert!(param_res.rows.is_empty());
    assert_eq!(tree_metric(plan(&param_res), |m| m.db_hits), 0);

    // Nested CALL without LIMIT runs normally with zero-alloc empty skip plan.
    assert_eq!(
        count(
            &mut conn,
            "UNWIND range(1, 5) AS i CALL { WITH i RETURN i + 1 AS j } RETURN count(j) AS c",
        ),
        5
    );
}
