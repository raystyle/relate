//! The local-procedure call-site rules: the standalone call form, the
//! in-query rules at every other position, implicit arguments and the
//! `YIELD … WHERE` filter. A submodule of the `local_callables` binary, so
//! it shares the process-level `local-callables` preview opt-in.

use relate::Value;

use super::{common, gated_connection, strings};

/// The fixture's procedure: the cast of a film, two columns.
const CITY_PROC: &str = "DEFINE PROCEDURE cities(name :: STRING, id :: INTEGER) :: (city :: STRING, code :: INTEGER) { \
     UNWIND [{n: 'Stefan', i: 1, c: 'Berlin', k: 49}, {n: 'Stefan', i: 2, c: 'Munich', k: 49}, \
             {n: 'Petra', i: 1, c: 'London', k: 44}] AS r \
     WITH r WHERE r.n = name AND r.i = id \
     RETURN r.c AS city, r.k AS code }";

#[test]
fn a_standalone_local_call_without_yield_returns_every_column() {
    let mut c = gated_connection();
    let r = c
        .query(&format!("{CITY_PROC} CALL cities('Stefan', 1)"))
        .unwrap();
    assert_eq!(r.header.columns, ["city", "code"]);
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], Value::String("Berlin".into()));
    assert_eq!(r.rows[0][1], Value::Int(49));
    // `YIELD *` on the standalone call is the same projection.
    let star = c
        .query(&format!("{CITY_PROC} CALL cities('Stefan', 1) YIELD *"))
        .unwrap();
    assert_eq!(star.rows, r.rows);
}

#[test]
fn a_standalone_local_call_takes_implicit_arguments_from_parameters() {
    use std::collections::BTreeMap;
    let mut c = gated_connection();
    let params = BTreeMap::from([
        ("name".to_string(), Value::String("Stefan".into())),
        ("id".to_string(), Value::Int(2)),
    ]);
    let r = c
        .query_with_params(&format!("{CITY_PROC} CALL cities"), params)
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], Value::String("Munich".into()));
}

#[test]
fn a_local_call_in_a_query_keeps_its_call_site_rules() {
    let mut c = gated_connection();
    for (query, needle) in [
        // YIELD * is for the standalone call only.
        (
            format!("{CITY_PROC} CALL cities('Stefan', 1) YIELD * RETURN city"),
            "YIELD * is not allowed",
        ),
        // A query cannot end with `CALL … YIELD` unless it is the whole query.
        (
            format!("{CITY_PROC} MATCH (n) CALL cities('Stefan', 1) YIELD city"),
            "cannot conclude with CALL",
        ),
        // Parentheses are mandatory inside a query.
        (
            format!("{CITY_PROC} MATCH (n) CALL cities YIELD city RETURN city"),
            "missing parentheses",
        ),
        // An aggregate cannot be a call argument.
        (
            format!("{CITY_PROC} MATCH (n) CALL cities('Stefan', count(n)) YIELD city RETURN city"),
            "aggregation functions are not allowed",
        ),
    ] {
        let err = c.query(&query).unwrap_err().to_string();
        assert!(err.contains(needle), "{query}: {err}");
    }
    // The standalone form still rejects an aggregate argument.
    let err = c
        .query(&format!("{CITY_PROC} CALL cities('Stefan', min(1))"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("aggregation functions are not allowed"),
        "{err}"
    );
}

#[test]
fn a_lone_local_call_in_a_subquery_is_not_the_standalone_form() {
    // Only the statement's own single clause is standalone: a `CALL` that is
    // alone inside `CALL { … }` still needs YIELD to expose its columns.
    let mut c = gated_connection();
    let err = c
        .query(&format!(
            "{CITY_PROC} CALL {{ CALL cities('Stefan', 1) }} RETURN 1"
        ))
        .unwrap_err()
        .to_string();
    assert!(err.contains("naming results implicitly"), "{err}");
    // Neither is `YIELD *`, nor an implicit-argument call of a procedure with
    // parameters, in that position.
    for (query, needle) in [
        (
            format!("{CITY_PROC} CALL {{ CALL cities('Stefan', 1) YIELD * }} RETURN 1"),
            "YIELD * is not allowed",
        ),
        (
            format!("{CITY_PROC} CALL {{ CALL cities }} RETURN 1"),
            "missing parentheses",
        ),
    ] {
        let err = c.query(&query).unwrap_err().to_string();
        assert!(err.contains(needle), "{query}: {err}");
    }
}

#[test]
fn a_local_call_in_a_next_part_or_union_arm_is_not_the_standalone_form() {
    // Every part of a top-level NEXT chain -- the first included -- and
    // every UNION arm is a query part, never the whole query: its local
    // calls keep the in-query call-site rules, judged before the rewrite
    // hides the call site.
    let mut c = gated_connection();
    for (query, needle) in [
        (
            format!("{CITY_PROC} RETURN 'x' AS city UNION CALL cities YIELD city RETURN city"),
            "missing parentheses",
        ),
        (
            format!(
                "{CITY_PROC} RETURN 'Stefan' AS who \
                 NEXT CALL cities(who, 1) YIELD city NEXT RETURN 1 AS done"
            ),
            "cannot conclude with CALL",
        ),
        (
            format!("{CITY_PROC} RETURN 'Stefan' AS who NEXT CALL cities(who, 1) YIELD city"),
            "cannot conclude with CALL",
        ),
        (
            format!("{CITY_PROC} CALL cities('Stefan', 1) YIELD city NEXT RETURN count(*) AS c"),
            "cannot conclude with CALL",
        ),
        (
            format!("{CITY_PROC} RETURN 1 AS a NEXT CALL cities YIELD city RETURN city"),
            "missing parentheses",
        ),
        (
            format!("{CITY_PROC} RETURN 1 AS a NEXT CALL cities('Stefan', 1) YIELD * RETURN city"),
            "YIELD * is not allowed",
        ),
        (
            format!("{CITY_PROC} CALL cities('Stefan', 1) NEXT RETURN 1 AS b"),
            "naming results implicitly",
        ),
        (
            format!("{CITY_PROC} RETURN 1 AS a NEXT CALL cities('Stefan', 1)"),
            "naming results implicitly",
        ),
    ] {
        let err = c.query(&query).unwrap_err().to_string();
        assert!(err.contains(needle), "{query}: {err}");
    }
    // A part that concludes with RETURN still runs.
    let r = c
        .query(&format!(
            "{CITY_PROC} RETURN 1 AS a NEXT CALL cities('Stefan', 1) YIELD city RETURN city"
        ))
        .unwrap();
    assert_eq!(strings(&r), ["Berlin"]);
}

#[test]
fn a_local_call_concluding_a_body_stage_feeding_a_next_is_rejected() {
    // A body's concluding leniency (a lone unfiltered call may conclude its
    // final stage) does not reach a stage that feeds a NEXT (42N71): a
    // local call gets the registered verdict there too, judged on the
    // written statement — after the rewrite the replacement ends in a
    // RETURN and the shape would silently be legal.
    let mut c = gated_connection();
    for (query, needle) in [
        (
            format!(
                "{CITY_PROC} CALL () {{ CALL cities('Stefan', 1) YIELD city \
                 NEXT RETURN count(*) AS c }} RETURN c"
            ),
            "cannot conclude with CALL",
        ),
        (
            format!(
                "{CITY_PROC} WHEN true THEN {{ CALL cities('Stefan', 1) YIELD city \
                 NEXT RETURN 1 AS a }}"
            ),
            "cannot conclude with CALL",
        ),
        (
            format!(
                "{CITY_PROC} RETURN EXISTS {{ CALL cities('Stefan', 1) YIELD city \
                 NEXT RETURN 1 AS a }} AS e"
            ),
            "cannot conclude with CALL",
        ),
    ] {
        let err = c.query(&query).unwrap_err().to_string();
        assert!(err.contains(needle), "{query}: {err}");
    }
    // The body's final stage — reached through a NEXT or not — keeps the
    // leniency.
    let query = format!(
        "{CITY_PROC} CALL () {{ RETURN 1 AS a NEXT CALL cities('Stefan', 1) YIELD city }} \
         RETURN 1 AS z"
    );
    c.query(&query)
        .unwrap_or_else(|error| panic!("{query}: {error}"));
}

#[test]
fn an_implicit_standalone_call_of_a_defaulted_procedure_fails_closed() {
    let mut c = gated_connection();
    let err = c
        .query("DEFINE PROCEDURE d(x :: INTEGER = 1) :: (v :: INTEGER) { RETURN x AS v } CALL d")
        .unwrap_err()
        .to_string();
    assert!(err.contains("default parameters"), "{err}");
}

#[test]
fn a_local_call_in_an_expression_subquery_follows_the_registered_rules() {
    // An EXISTS body's call may conclude it, exactly as a registered
    // procedure's may (live 2026.10), and still needs its parentheses.
    let mut c = gated_connection();
    for (query, expected) in [
        (
            format!("{CITY_PROC} RETURN EXISTS {{ CALL cities('Stefan', 1) YIELD city }} AS e"),
            true,
        ),
        (
            format!("{CITY_PROC} RETURN EXISTS {{ CALL cities('Nobody', 1) YIELD city }} AS e"),
            false,
        ),
    ] {
        let r = c
            .query(&query)
            .unwrap_or_else(|err| panic!("{query}: {err}"));
        assert_eq!(r.rows[0][0], Value::Bool(expected), "{query}");
    }
    let registered = c
        .query("RETURN EXISTS { MATCH (n) CALL db.labels() YIELD label } AS e")
        .unwrap();
    assert_eq!(registered.rows.len(), 1);
    let err = c
        .query(&format!(
            "{CITY_PROC} RETURN EXISTS {{ CALL cities YIELD city }} AS e"
        ))
        .unwrap_err()
        .to_string();
    assert!(err.contains("missing parentheses"), "{err}");
}

#[test]
fn a_call_of_a_parameterless_local_procedure_in_a_subquery_needs_parentheses() {
    // A call inside a subquery is never the standalone call, so it needs the
    // parentheses even with no arguments to pass -- the rule registered
    // procedures follow (live 2026.10 rejects `CALL { CALL db.awaitIndexes }`).
    let mut c = gated_connection();
    for query in [
        "DEFINE PROCEDURE one() :: (v :: INTEGER) { RETURN 1 AS v } \
         CALL { CALL one YIELD v RETURN v } RETURN v",
        "DEFINE PROCEDURE noop() { CREATE (:Marker) FINISH } \
         CALL { CALL noop } RETURN 1 AS one",
    ] {
        let err = c.query(query).unwrap_err().to_string();
        assert!(err.contains("missing parentheses"), "{query}: {err}");
    }
    let ok = c
        .query(
            "DEFINE PROCEDURE noop() { CREATE (:Marker) FINISH } \
             CALL { CALL noop() } RETURN 1 AS one",
        )
        .unwrap();
    assert_eq!(ok.rows[0][0], Value::Int(1));
}

#[test]
fn yield_where_filters_the_yielded_rows_and_sees_the_outer_row() {
    let mut c = gated_connection();
    let def = "DEFINE PROCEDURE nums(lo :: INTEGER) :: (n :: INTEGER) { \
               UNWIND range(1, 5) AS i WITH i WHERE i >= lo RETURN i AS n } ";
    // The written WHERE sees the yielded (aliased) column.
    let r = c
        .query(&format!(
            "{def}CALL nums(1) YIELD n AS m WHERE m > 3 RETURN m ORDER BY m"
        ))
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(4)], vec![Value::Int(5)]]);
    // ... and an outer variable bound before the call.
    let r = c
        .query(&format!(
            "{def}UNWIND [2, 4] AS cap CALL nums(1) YIELD n WHERE n <= cap \
             RETURN cap, count(n) AS c ORDER BY cap"
        ))
        .unwrap();
    assert_eq!(
        r.rows,
        vec![
            vec![Value::Int(2), Value::Int(2)],
            vec![Value::Int(4), Value::Int(4)]
        ]
    );
    // `YIELD *` is standalone-only and a standalone call cannot carry a
    // WHERE (the composition rules of registered procedures), so neither
    // spelling reaches the filter.
    let err = c
        .query(&format!("{def}CALL nums(1) YIELD * WHERE n = 2"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("standalone call cannot carry a WHERE"),
        "{err}"
    );
    // OPTIONAL CALL keeps the outer row, null-extended, when the WHERE
    // removes every yielded row.
    let r = c
        .query(&format!(
            "{def}OPTIONAL CALL nums(1) YIELD n WHERE n > 9 RETURN n"
        ))
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Null]]);
}

/// An `OPTIONAL CALL` of a void local procedure is the redundant-optional
/// procedure notification (`03N61`, naming the procedure), never the
/// unit-subquery one (`03N62`) its rewritten shell would otherwise be; a
/// procedure that yields a column is not redundant, and an `OPTIONAL CALL
/// { … }` written beside a local definition still raises `03N62`.
#[test]
fn optional_call_of_a_void_local_procedure_raises_the_procedure_notification() {
    use relate_model::wire::NotificationKind::{
        RedundantOptionalProcedure, RedundantOptionalSubquery,
    };

    let defs = "DEFINE PROCEDURE noop() { CREATE (:Marker) FINISH } \
                DEFINE PROCEDURE one() :: (v :: INTEGER) { RETURN 1 AS v } ";
    let mut c = gated_connection();

    let void = c
        .query(&format!("EXPLAIN {defs}OPTIONAL CALL noop()"))
        .unwrap();
    let fired = common::rows::notifications_of_kind(&void, RedundantOptionalProcedure);
    assert_eq!(fired.len(), 1);
    assert!(
        fired[0]
            .description()
            .contains("`CALL noop()` is a void procedure"),
        "unexpected description: {}",
        fired[0].description()
    );
    assert!(!common::rows::has_notification(
        &void,
        RedundantOptionalSubquery
    ));

    let yielding = c
        .query(&format!(
            "EXPLAIN {defs}OPTIONAL CALL one() YIELD v RETURN v"
        ))
        .unwrap();
    assert!(!common::rows::has_notification(
        &yielding,
        RedundantOptionalProcedure
    ));
    assert!(!common::rows::has_notification(
        &yielding,
        RedundantOptionalSubquery
    ));

    let written = c
        .query(&format!("EXPLAIN {defs}OPTIONAL CALL () {{ CREATE (:A) }}"))
        .unwrap();
    assert!(common::rows::has_notification(
        &written,
        RedundantOptionalSubquery
    ));
    assert!(!common::rows::has_notification(
        &written,
        RedundantOptionalProcedure
    ));
}
