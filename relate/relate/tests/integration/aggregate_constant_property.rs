//! An aggregate combined with a constant or client-parameter property
//! access — a map literal's property (`count(*) * {a: 1}.a`), a
//! temporal constructor's component (`count(*) * date('2024-01-01').year`),
//! a point constructor's coordinate (`count(*) * point({x: 1.0, y: 2.0}).x`),
//! a client parameter's property (`count(*) * $p.x`,
//! `count(*) * date($d).year`), and arithmetic over one
//! (`count(*) * ({a: 1}.a + 1)`, `count(*) * ($p.x + 1)`) — is
//! accepted with the expression's value: the grouping walk's
//! atomic-leaf classification descends into any property whose target
//! mentions no row variable, exactly as it already descended through
//! the call and indexing shapes (`count(*) * size('abc')`,
//! `count(*) * [1, 2][0]`). Client parameters are fixed per statement
//! (never row/grouping inputs), and volatile call sites are no grouping
//! input either (`count(*) * rand()` and `count(*) * rand().x` pass the
//! gate, the latter answering the evaluator's type error). The executed
//! answers are pinned here beside the row-reading counter-cases the
//! widening must not cross: a real variable's property, a container
//! that reads a variable, a mixed parameter-plus-variable container,
//! and a subquery target that reads a row variable.

use crate::common;

use relate::{Connection, Value};

use common::fixtures::connection;
use common::rows::{err_text, row, row_with_params, run, run_with_params};
use common::values::{date_value, map, params, string};

/// Run `query` and assert it answers exactly one row of `expected` —
/// the query-and-assert shape every accept case in this family pins.
fn answers_one_row(c: &mut Connection, query: &str, expected: Value) {
    assert_eq!(row(c, query), vec![expected], "{query}");
}

/// [`answers_one_row`] with client parameters.
fn answers_one_row_with_params(
    c: &mut Connection,
    query: &str,
    param_entries: &[(&str, Value)],
    expected: Value,
) {
    assert_eq!(
        row_with_params(c, query, params(param_entries)),
        vec![expected],
        "{query}"
    );
}

/// A `{x: <n>}` map value used as the `$p` parameter across the
/// parameter-property cases below.
fn p_x(x: i64) -> Value {
    map(&[("x", Value::Int(x))])
}

// The four reported shapes, executed with their answers: over the
// degenerate single-row group each count is 1, so the constant's own
// value answers.
#[test]
fn an_aggregate_over_a_constant_with_a_property_access_answers_the_constant() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN count(*) * {a: 1}.a AS c", Value::Int(1)),
        (
            "RETURN count(*) * date('2024-01-01').year AS c",
            Value::Int(2024),
        ),
        (
            "RETURN count(*) * point({x: 1.0, y: 2.0}).x AS c",
            Value::Float(1.0),
        ),
        ("RETURN count(*) * ({a: 1}.a + 1) AS c", Value::Int(2)),
    ] {
        answers_one_row(&mut c, query, expected);
    }
}

// The same shapes over real rows and through a WITH projection: the
// aggregate folds the group (count 3) and the spelled constant
// multiplies per group — the grouping discipline is the only thing
// that changed, not the arithmetic.
#[test]
fn the_constant_property_rides_real_groups_and_with_projections() {
    let mut c = connection();
    answers_one_row(
        &mut c,
        "UNWIND [1, 2, 3] AS x RETURN count(*) * {a: 5}.a AS c",
        Value::Int(15),
    );
    answers_one_row(
        &mut c,
        "UNWIND [1, 2] AS x WITH count(*) * {a: 2}.a AS c RETURN c",
        Value::Int(4),
    );
    // A constructor over a spelled constant target nests the same way:
    // the temporal component of a constructed map's date.
    answers_one_row(
        &mut c,
        "UNWIND [1] AS x RETURN count(*) * date({a: '2024-01-01'}.a).year AS c",
        Value::Int(2024),
    );
}

// The controls the walk already descended through — a call and an
// indexing of constants — keep their answers, pinning that the fix
// widened the property arm only.
#[test]
fn the_call_and_indexing_controls_keep_their_answers() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN count(*) * [1, 2][0] AS c", Value::Int(1)),
        ("RETURN count(*) * size('abc') AS c", Value::Int(3)),
        ("RETURN count(*) * abs(-1) AS c", Value::Int(1)),
    ] {
        answers_one_row(&mut c, query, expected);
    }
}

// The widening stops at the row: a real variable's property beside an
// aggregate stays the ambiguous-aggregation rejection, and any
// container that reads a row variable — even alongside a client
// parameter — surfaces that read.
#[test]
fn row_reading_targets_stay_rejected() {
    let mut c = connection();
    run(&mut c, "CREATE (:N {prop: 1})");

    let err = err_text(c.query("MATCH (n) RETURN count(*) * n.prop AS c"));
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "a real variable's property must stay rejected, got: {err}"
    );

    let err = err_text(c.query("UNWIND [1] AS x RETURN count(*) * {a: x}.a AS c"));
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "a variable-carrying map's property must stay rejected, got: {err}"
    );

    let err = err_text(c.query_with_params(
        "UNWIND [1] AS x RETURN count(*) * {a: $p.x, b: x}.a AS c",
        params(&[("p", p_x(2))]),
    ));
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "a mixed parameter-and-variable map's property must stay rejected, got: {err}"
    );
}

// Client parameters are fixed per statement, never row/grouping inputs:
// bare parameter properties, map containers, arithmetic, chained
// accesses, and constructors over string or temporal parameter values
// all execute beside aggregates.
#[test]
fn parameter_property_shapes_and_constructors_execute_beside_aggregates() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN count(*) * $p.x AS c", Value::Int(2)),
        ("RETURN count(*) * {a: $p.x}.a AS c", Value::Int(2)),
        ("RETURN count(*) * ($p.x + 1) AS c", Value::Int(3)),
    ] {
        answers_one_row_with_params(&mut c, query, &[("p", p_x(2))], expected);
    }

    answers_one_row_with_params(
        &mut c,
        "RETURN count(*) * $p.a.b AS c",
        &[("p", map(&[("a", map(&[("b", Value::Int(3))]))]))],
        Value::Int(3),
    );

    for d in [string("2024-01-01"), date_value("2024-01-01")] {
        answers_one_row_with_params(
            &mut c,
            "RETURN count(*) * date($d).year AS c",
            &[("d", d)],
            Value::Int(2024),
        );
    }
}

// Parameter properties behave identically across real groups, keyed
// groupings, empty inputs, and WITH projections.
#[test]
fn parameter_properties_ride_real_groups_empty_input_and_with_projections() {
    let mut c = connection();
    answers_one_row_with_params(
        &mut c,
        "UNWIND [1, 2, 3] AS x RETURN count(*) * $p.x AS c",
        &[("p", p_x(2))],
        Value::Int(6),
    );
    let grouped = run_with_params(
        &mut c,
        "UNWIND [1, 1, 2] AS x RETURN x, count(*) * $p.x AS c ORDER BY x",
        params(&[("p", p_x(2))]),
    );
    assert_eq!(
        grouped.rows,
        vec![
            vec![Value::Int(1), Value::Int(4)],
            vec![Value::Int(2), Value::Int(2)],
        ]
    );
    answers_one_row_with_params(
        &mut c,
        "UNWIND [] AS x RETURN count(*) * $p.x AS c",
        &[("p", p_x(2))],
        Value::Int(0),
    );
    answers_one_row_with_params(
        &mut c,
        "UNWIND [1, 2] AS x WITH count(*) * $p.x AS c RETURN c",
        &[("p", p_x(2))],
        Value::Int(4),
    );
}

// Parameter properties work in aggregating ORDER BY and WHERE (HAVING),
// changing sort order when the parameter flips sign.
#[test]
fn parameter_properties_work_in_aggregating_order_by_and_where() {
    let mut c = connection();
    let order_query = "UNWIND [1, 1, 2] AS x RETURN x, count(*) AS c ORDER BY count(*) * $p.x DESC";
    let ordered = run_with_params(&mut c, order_query, params(&[("p", p_x(2))]));
    assert_eq!(
        ordered.rows,
        vec![
            vec![Value::Int(1), Value::Int(2)],
            vec![Value::Int(2), Value::Int(1)],
        ]
    );
    let ordered_neg = run_with_params(&mut c, order_query, params(&[("p", p_x(-1))]));
    assert_eq!(
        ordered_neg.rows,
        vec![
            vec![Value::Int(2), Value::Int(1)],
            vec![Value::Int(1), Value::Int(2)],
        ]
    );
    let filtered = run_with_params(
        &mut c,
        "UNWIND [1, 1, 2] AS x WITH x, count(*) AS c WHERE count(*) * $p.x > 2 RETURN x, c",
        params(&[("p", p_x(2))]),
    );
    assert_eq!(filtered.rows, vec![vec![Value::Int(1), Value::Int(2)]]);
}

// Repeated execution with different parameter values: the plan cache
// must not bake in the first call's parameter value.
#[test]
fn parameter_properties_beside_aggregates_rebind_across_cached_executions() {
    let mut c = connection();
    let query = "RETURN count(*) * $p.x AS c";
    answers_one_row_with_params(&mut c, query, &[("p", p_x(2))], Value::Int(2));
    answers_one_row_with_params(&mut c, query, &[("p", p_x(5))], Value::Int(5));
}

// A parameter nested under a subquery body or a pattern's property map
// is still not a row variable: it passes the grouping gate and reaches
// the evaluator just like its literal twin, whereas a subquery reading
// a row variable stays rejected by the grouping gate.
#[test]
fn a_parameter_nested_under_a_subquery_or_pattern_reaches_the_evaluator() {
    let mut c = connection();
    for query in [
        "RETURN count(*) * (COUNT { RETURN $k }).x AS c",
        "RETURN count(*) * exists { MATCH ( {p: $k}) }.x AS c",
    ] {
        let err = err_text(c.query_with_params(query, params(&[("k", Value::Int(1))])));
        assert!(
            err.contains("property access requires a map"),
            "{query}: a parameter-only subquery/pattern target must reach the evaluator, got: {err}"
        );
    }
    // The literal twins match the exact same evaluator verdict.
    for query in [
        "RETURN count(*) * (COUNT { RETURN 1 }).x AS c",
        "RETURN count(*) * exists { MATCH ( {p: 1}) }.x AS c",
    ] {
        let err = err_text(c.query(query));
        assert!(
            err.contains("property access requires a map"),
            "{query}: the literal twin must reach the evaluator, got: {err}"
        );
    }
    // A subquery target that reads a row variable stays rejected by the
    // grouping gate.
    let err = err_text(c.query("UNWIND [1] AS n RETURN count(*) * (COUNT { RETURN n }).x AS c"));
    assert!(
        err.contains("AmbiguousAggregationExpression"),
        "a row-variable subquery target must stay rejected, got: {err}"
    );
}

// The no-input statement's wider spellings and the volatile boundary,
// every answer the live reference's (Neo4j 2026.10.1 enterprise,
// probed 2026-12-03): arithmetic inside the container and a chained
// component of a constant answer the reference's values through the
// same descent, and a volatile call site is no grouping input — the
// reference's gate admits the bare call beside an aggregate and the
// property on one, the latter answering the evaluator's
// property-on-float type error, not a grouping rejection.
#[test]
fn the_no_input_spellings_and_volatile_calls_match_the_reference() {
    let mut c = connection();
    answers_one_row(&mut c, "RETURN count(*) * {a: 1 + 2}.a AS c", Value::Int(3));
    answers_one_row(
        &mut c,
        "RETURN count(*) * {a: {b: 2}}.a.b AS c",
        Value::Int(2),
    );

    // The volatile call sites: admitted beside the aggregate, answering
    // the evaluator (the reference's own verdicts).
    answers_one_row(
        &mut c,
        "RETURN valueType(count(*) * rand()) AS c",
        string("FLOAT NOT NULL"),
    );

    // A property on one passes the gate and answers the evaluator's
    // property-on-float rejection — the reference's own verdict shape.
    let err = err_text(c.query("RETURN count(*) * rand().x AS c"));
    assert!(err.contains("property access requires a map"), "got: {err}");
}
