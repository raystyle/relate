//! `coalesce` evaluates its arguments left to right and stops at the first
//! non-null one, so a later argument that would raise (`1 / 0`) never runs
//! once an earlier one answers — Neo4j returns `1` for
//! `UNWIND [1] AS u RETURN coalesce(u, 1 / 0)`.

use crate::common;

use relate::Value;

use common::fixtures::connection;
use common::rows::{assert_division_by_zero, fresh_scalar_one as one, rows, run};

#[test]
fn a_non_null_argument_protects_every_later_argument() {
    for query in [
        "UNWIND [1] AS u RETURN coalesce(u, 1 / 0) AS m",
        "UNWIND [1] AS u RETURN coalesce(null, u, 1 / 0) AS m",
        "UNWIND [1] AS u RETURN coalesce(u, 1 / 0, 2) AS m",
        "WITH 1 AS u RETURN coalesce(u, 1 / 0) AS m",
        "RETURN coalesce(1, 1 / 0) AS m",
        "UNWIND [1] AS u RETURN [i IN [u] | coalesce(i, 1 / 0)][0] AS m",
        "UNWIND [1] AS u RETURN coalesce(u, toInteger('x') + 1 / 0) AS m",
    ] {
        assert_eq!(one(query), Value::Int(1), "{query}");
    }
}

#[test]
fn a_guarded_coalesce_holds_in_where_case_and_order_by() {
    assert_eq!(
        rows(
            &mut connection(),
            "UNWIND [1, 2] AS u WITH u WHERE coalesce(u, 1 / 0) = 1 RETURN u"
        ),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        one("UNWIND [1] AS u RETURN CASE WHEN coalesce(u, 1 / 0) = 1 THEN 'y' END AS m"),
        Value::String("y".into())
    );
    assert_eq!(
        rows(
            &mut connection(),
            "UNWIND [2, 1] AS u WITH u ORDER BY coalesce(u, 1 / 0) RETURN u"
        ),
        vec![vec![Value::Int(1)], vec![Value::Int(2)]]
    );
}

#[test]
fn a_property_argument_protects_the_rest_in_a_node_scan() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:P {v: 1}), (:P {v: 2})");
    assert_eq!(
        rows(
            &mut conn,
            "MATCH (n:P) WHERE coalesce(n.v, 1 / 0) = 1 RETURN n.v AS v"
        ),
        vec![vec![Value::Int(1)]]
    );
    assert_eq!(
        rows(
            &mut conn,
            "MATCH (n:P) RETURN coalesce(n.v, 1 / 0) AS v ORDER BY v"
        ),
        vec![vec![Value::Int(1)], vec![Value::Int(2)]]
    );
}

#[test]
fn an_aggregate_argument_protects_the_rest_of_the_projection() {
    for query in [
        "UNWIND [1] AS x RETURN coalesce(count(*), 1 / 0) AS m",
        "UNWIND [1] AS x RETURN coalesce(null, count(*), 1 / 0) AS m",
    ] {
        assert_eq!(one(query), Value::Int(1), "{query}");
    }
    // Every aggregate argument is still folded with its group.
    assert_eq!(
        one("UNWIND [1, 2] AS x RETURN coalesce(sum(x), count(x)) AS m"),
        Value::Int(3)
    );
    assert_eq!(
        one("UNWIND [1, 2] AS x RETURN coalesce(null, sum(x), count(x)) AS m"),
        Value::Int(3)
    );
    assert_eq!(
        one("UNWIND [null] AS x RETURN coalesce(max(x), count(*)) AS m"),
        Value::Int(1)
    );
}

#[test]
fn a_null_argument_still_evaluates_the_next() {
    for query in [
        "RETURN coalesce(null, 1 / 0) AS m",
        "UNWIND [null] AS u RETURN coalesce(u, 1 / 0) AS m",
        "UNWIND [1, null] AS u RETURN coalesce(u, 1 / 0) AS m",
        "UNWIND [null] AS x RETURN coalesce(max(x), 1 / 0) AS m",
    ] {
        assert_division_by_zero(&mut connection(), query);
    }
    let mut conn = connection();
    run(&mut conn, "CREATE (:P {v: 1})");
    assert_division_by_zero(&mut conn, "MATCH (n:P) RETURN coalesce(n.w, 1 / 0) AS m");
    assert_eq!(
        one("UNWIND [null] AS u RETURN coalesce(u, null) AS m"),
        Value::Null
    );
}
