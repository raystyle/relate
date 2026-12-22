//! REL8-3184: Cypher function names are case-insensitive, so an `ORDER BY`
//! expression under `DISTINCT` or aggregation matches a projected function
//! expression spelled with different casing (`abs(n.age)` vs `ABS(n.age)`),
//! while preserving projected column display names and keeping variable names,
//! property keys, and different function names case-/name-sensitive.

use crate::common;

use common::fixtures::connection;
use common::rows::{column_ints, err_text, first_column_ints, first_column_strings, run};
use relate::{Connection, Value};

fn fixture() -> Connection {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE (:Person {age: -25, name: 'Alice'}), \
                (:Person {age: 30, name: 'bob'}), \
                (:Person {age: -10, name: 'CHARLIE'}), \
                (:Person {age: -25, name: 'Dave'})",
    );
    conn
}

/// The reported DISTINCT repro and its swapped-case twin: rows sort by the
/// case-variant function call and each query preserves its projected column
/// header spelling.
#[test]
fn distinct_order_by_matches_function_name_case_and_preserves_header() {
    let mut conn = fixture();

    let lower_proj = run(
        &mut conn,
        "MATCH (n:Person) RETURN DISTINCT abs(n.age) ORDER BY ABS(n.age)",
    );
    assert_eq!(lower_proj.header.columns, ["abs(n.age)"]);
    assert_eq!(first_column_ints(&lower_proj), [10, 25, 30]);

    let upper_proj = run(
        &mut conn,
        "MATCH (n:Person) RETURN DISTINCT ABS(n.age) ORDER BY abs(n.age) DESC",
    );
    assert_eq!(upper_proj.header.columns, ["ABS(n.age)"]);
    assert_eq!(first_column_ints(&upper_proj), [30, 25, 10]);

    let mixed = run(
        &mut conn,
        "MATCH (n:Person) RETURN DISTINCT toLower(n.name) ORDER BY ToLoWeR(n.name)",
    );
    assert_eq!(mixed.header.columns, ["toLower(n.name)"]);
    assert_eq!(
        first_column_strings(&mixed),
        ["alice", "bob", "charlie", "dave"]
    );
}

/// Compound, nested, namespaced, windowed (`LIMIT`), `WITH`, and shadowed-alias
/// `DISTINCT` variants all match across function-name casing.
#[test]
fn distinct_variants_match_function_name_case() {
    let mut conn = fixture();

    // Compound expression wrapping the restated function call.
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n:Person) RETURN DISTINCT abs(n.age) ORDER BY 100 - ABS(n.age)",
        ),
        [30, 25, 10]
    );

    // Nested function calls.
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n:Person) RETURN DISTINCT abs(toInteger(n.age)) \
             ORDER BY ABS(TOINTEGER(n.age))",
        ),
        [10, 25, 30]
    );

    // Namespaced function call.
    let namespaced = run(
        &mut conn,
        "MATCH (n:Person) \
         RETURN DISTINCT point.distance(point({x: 0, y: 0}), point({x: n.age, y: 0})) \
         ORDER BY POINT.DISTANCE(POINT({x: 0, y: 0}), POINT({x: n.age, y: 0}))",
    );
    assert_eq!(
        namespaced.rows,
        vec![
            vec![Value::Float(10.0)],
            vec![Value::Float(25.0)],
            vec![Value::Float(30.0)],
        ]
    );

    // Top-k windowed DISTINCT.
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n:Person) RETURN DISTINCT abs(n.age) AS a ORDER BY ABS(n.age) LIMIT 2",
        ),
        [10, 25]
    );

    // WITH DISTINCT.
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n:Person) WITH DISTINCT abs(n.age) AS a ORDER BY ABS(n.age) DESC RETURN a",
        ),
        [30, 25, 10]
    );

    // Verbatim restatement past a shadowing alias (`AS n`).
    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n:Person) RETURN DISTINCT abs(n.age) AS n ORDER BY ABS(n.age) DESC",
        ),
        [30, 25, 10]
    );
}

/// Aggregating queries (implicit grouping, explicit `GROUP BY`, `LIMIT`,
/// compound `ORDER BY`, and shadowed alias) match across function-name casing.
#[test]
fn aggregate_and_group_by_order_by_match_function_name_case() {
    let mut conn = fixture();

    let agg = run(
        &mut conn,
        "MATCH (n:Person) RETURN abs(n.age), count(*) ORDER BY ABS(n.age)",
    );
    assert_eq!(agg.header.columns, ["abs(n.age)", "count(*)"]);
    assert_eq!(
        agg.rows,
        vec![
            vec![Value::Int(10), Value::Int(1)],
            vec![Value::Int(25), Value::Int(2)],
            vec![Value::Int(30), Value::Int(1)],
        ]
    );

    let agg_aliased = run(
        &mut conn,
        "MATCH (n:Person) RETURN abs(n.age) AS a, count(*) ORDER BY ABS(n.age) DESC",
    );
    assert_eq!(
        agg_aliased.rows,
        vec![
            vec![Value::Int(30), Value::Int(1)],
            vec![Value::Int(25), Value::Int(2)],
            vec![Value::Int(10), Value::Int(1)],
        ]
    );

    let agg_limited = run(
        &mut conn,
        "MATCH (n:Person) RETURN abs(n.age), count(*) ORDER BY ABS(n.age) LIMIT 2",
    );
    assert_eq!(
        agg_limited.rows,
        vec![
            vec![Value::Int(10), Value::Int(1)],
            vec![Value::Int(25), Value::Int(2)],
        ]
    );

    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n:Person) RETURN abs(n.age), count(*) ORDER BY ABS(n.age) + count(*)",
        ),
        [10, 25, 30]
    );

    assert_eq!(
        column_ints(
            &mut conn,
            "MATCH (n:Person) RETURN abs(n.age) AS n, count(*) ORDER BY ABS(n.age) DESC",
        ),
        [30, 25, 10]
    );

    let explicit_gb = run(
        &mut conn,
        "MATCH (n:Person) RETURN abs(n.age) AS a, count(*) \
         GROUP BY abs(n.age) ORDER BY ABS(n.age)",
    );
    assert_eq!(
        explicit_gb.rows,
        vec![
            vec![Value::Int(10), Value::Int(1)],
            vec![Value::Int(25), Value::Int(2)],
            vec![Value::Int(30), Value::Int(1)],
        ]
    );

    let case_variant_gb = run(
        &mut conn,
        "MATCH (n:Person) RETURN abs(n.age), count(*) \
         GROUP BY ABS(n.age) ORDER BY abs(n.age) DESC",
    );
    assert_eq!(case_variant_gb.header.columns, ["abs(n.age)", "count(*)"]);
    assert_eq!(first_column_ints(&case_variant_gb), [30, 25, 10]);
}

/// Negative controls: a different function name, an undefined variable, a
/// case-mismatched variable, and a case-mismatched property key all still
/// reject as `UndefinedVariable`.
#[test]
fn order_by_rejects_different_function_and_case_mismatched_identifiers() {
    let mut conn = fixture();

    for query in [
        "MATCH (n:Person) RETURN DISTINCT abs(n.age) ORDER BY sign(n.age)",
        "MATCH (n:Person) RETURN DISTINCT abs(n.age) ORDER BY ABS(m.age)",
        "MATCH (n:Person) RETURN DISTINCT abs(n.age) ORDER BY ABS(N.age)",
        "MATCH (n:Person) RETURN DISTINCT abs(n.age) ORDER BY ABS(n.AGE)",
        "MATCH (n:Person) RETURN abs(n.age), count(*) ORDER BY sign(n.age)",
        "MATCH (n:Person) RETURN abs(n.age), count(*) ORDER BY ABS(m.age)",
    ] {
        let err = err_text(conn.query(query));
        assert!(
            err.contains("UndefinedVariable"),
            "{query}: expected UndefinedVariable, got {err}"
        );
    }
}
