//! The percentile argument's validation over an empty input (REL8-2617):
//! an argument that reads no variable is validated once per aggregation,
//! before any row lands, so the invalid values both engines reject with
//! rows are rejected over an emptied input too — keyless or keyed —
//! instead of answering null. Valid arguments keep the null answer an
//! empty group reports (boundaries included), a bound parameter is
//! validated by the value it carries, and an argument reading a variable
//! keeps the per-group check: no row, no percentile to report.

use crate::common;

use common::fixtures::connection;
use common::rows::{first_column, refused, refused_literal, run, run_with_params};
use common::values::params;
use relate::Value;

/// The invalid argument is rejected over an empty input: both percentile
/// kinds, the two reported values, a compounded literal, and the keyed
/// projection whose zero rows leave no group to finish. With rows the same
/// argument was already rejected; the rejection and its class are
/// unchanged.
#[test]
fn invalid_percentile_argument_is_rejected_over_an_empty_input() {
    let mut conn = connection();
    for statement in [
        "UNWIND [] AS x RETURN percentileCont(x, 1.5) AS c",
        "UNWIND [] AS x RETURN percentileDisc(x, -1) AS c",
        "UNWIND [] AS x RETURN percentileCont(x, 0.5 + 1.0) AS c",
        "UNWIND [] AS x RETURN x, percentileDisc(x, 2) AS c",
    ] {
        let err = refused_literal(&mut conn, statement).to_string();
        assert!(
            err.contains("NumberOutOfRange: percentile"),
            "`{statement}` must carry the range rejection, got {err}"
        );
    }
    let err = refused_literal(
        &mut conn,
        "UNWIND [1, 2] AS x RETURN percentileCont(x, 1.5) AS c",
    )
    .to_string();
    assert!(
        err.contains("NumberOutOfRange: percentile"),
        "with rows the rejection is unchanged: {err}"
    );
}

/// The accepted arguments keep the null answer over an empty input — the
/// boundaries included — and a bound parameter is validated by its value:
/// rejected out of range, null-free in range.
#[test]
fn valid_percentile_argument_over_an_empty_input_answers_null() {
    let mut conn = connection();
    for statement in [
        "UNWIND [] AS x RETURN percentileCont(x, 0.0) AS c",
        "UNWIND [] AS x RETURN percentileCont(x, 0.5) AS c",
        "UNWIND [] AS x RETURN percentileDisc(x, 1.0) AS c",
        // A variable-reading argument keeps the per-group check: an empty
        // group has no row to read it from.
        "UNWIND [] AS x RETURN percentileCont(x, x) AS c",
    ] {
        let result = run(&mut conn, statement);
        assert_eq!(first_column(&result), vec![Value::Null], "`{statement}`");
    }
    let err = refused(
        &mut conn,
        "UNWIND [] AS x RETURN percentileCont(x, $p) AS c",
        params(&[("p", Value::Float(1.5))]),
    )
    .to_string();
    assert!(
        err.contains("NumberOutOfRange: percentile"),
        "a parameter out of range is rejected: {err}"
    );
    let result = run_with_params(
        &mut conn,
        "UNWIND [] AS x RETURN percentileCont(x, $p) AS c",
        params(&[("p", Value::Float(0.5))]),
    );
    assert_eq!(first_column(&result), vec![Value::Null]);
}
