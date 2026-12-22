//! Aggregate arguments reject `rand()` and `randomUUID()` wherever they
//! hide: under `CASE`, list and map literals, comprehensions, subscripts,
//! map projections, string interpolation and nested subquery bodies. The
//! reference engine's aggregate-argument rule reads the whole expression
//! tree, so the rejection is a compile-time `NonConstantExpression`.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_ce_rejection, refused_literal, rows, run};
use relate::Value;

const REJECTED_SHAPES: &[&str] = &[
    "count(CASE WHEN true THEN randomUUID() ELSE null END)",
    "count(CASE WHEN n.id > 0 THEN rand() END)",
    "count(CASE rand() WHEN 1 THEN 1 END)",
    "count(DISTINCT CASE WHEN true THEN randomUUID() END)",
    "collect(CASE WHEN true THEN randomUUID() END)",
    "sum(rand())",
    "count(n.id + rand())",
    "count(coalesce(null, rand()))",
    "count([rand()])",
    "count({a: rand()})",
    "count({a: {b: rand()}}.a)",
    "count([x IN [1, 2] | rand()])",
    "count([x IN [1, 2] WHERE rand() > 0.5])",
    "count(any(x IN [1] WHERE rand() > 0.5))",
    "count(reduce(a = 0, x IN [1] | a + rand()))",
    "count([1, 2][toInteger(rand())])",
    "count([1, 2][0..toInteger(rand())])",
    "count(n[toString(randomUUID())])",
    "count(n{.id, r: rand()})",
    "count(n.id IN [rand()])",
    "count(s'{rand()}')",
    "count(EXISTS { MATCH (m) WHERE rand() > 0.5 })",
    "count(COUNT { MATCH (m) WHERE toString(randomUUID()) = 'x' })",
    "count([(n)-->(m) WHERE rand() > 1 | 1])",
    "count(COUNT { MATCH (m) RETURN rand() AS r })",
    "count(EXISTS { MATCH (m) WITH m, randomUUID() AS u RETURN u })",
    "count(COLLECT { MATCH (m) RETURN rand() AS r })",
];

fn person_store() -> relate::Connection {
    let mut conn = connection();
    run(
        &mut conn,
        "UNWIND range(1, 14) AS id CREATE (:Person {id: id})",
    );
    conn
}

#[test]
fn nondeterministic_calls_hidden_in_aggregate_arguments_are_rejected() {
    let mut conn = person_store();
    for shape in REJECTED_SHAPES {
        let statement = format!("MATCH (n:Person) RETURN {shape} AS s");
        assert_ce_rejection(
            &mut conn,
            &statement,
            "NonConstantExpression: non-constant expression used inside aggregation",
            "SyntaxError",
        );
    }
}

#[test]
fn aggregates_under_a_scalar_wrapper_are_judged_too() {
    let mut conn = person_store();
    for shape in [
        "coalesce(count(randomUUID()), 0)",
        "size(collect(CASE WHEN true THEN randomUUID() END))",
        "toString(sum(rand()))",
        "[count(rand())]",
    ] {
        let statement = format!("MATCH (n:Person) RETURN {shape} AS s");
        let error = refused_literal(&mut conn, &statement);
        assert!(
            error.to_string().contains("NonConstantExpression"),
            "`{statement}` must be a NonConstantExpression, got: {error}"
        );
    }
}

#[test]
fn aggregate_arguments_outside_the_rejected_pair_still_answer() {
    let mut conn = person_store();
    for (shape, expected) in [
        ("count(CASE WHEN true THEN 1 ELSE null END)", 14),
        ("count([x IN [1, 2] | x])", 14),
        ("count(n.id IN [1, 2])", 14),
        ("count(EXISTS { MATCH (m) WHERE m.id > 0 })", 14),
        ("count(timestamp())", 14),
        ("count(toString(n.id))", 14),
    ] {
        let statement = format!("MATCH (n:Person) RETURN {shape} AS s");
        assert_eq!(
            rows(&mut conn, &statement),
            vec![vec![Value::Int(expected)]],
            "{statement}"
        );
    }
}

#[test]
fn nondeterministic_calls_outside_aggregate_arguments_still_answer() {
    let mut conn = person_store();
    assert_eq!(
        rows(
            &mut conn,
            "MATCH (n:Person) RETURN count(n) AS s, size(randomUUID()) AS u"
        ),
        vec![vec![Value::Int(14), Value::Int(36)]]
    );
    assert_eq!(
        rows(
            &mut conn,
            "MATCH (n:Person) WITH n, rand() AS r RETURN count(r >= 0) AS s"
        ),
        vec![vec![Value::Int(14)]]
    );
}
