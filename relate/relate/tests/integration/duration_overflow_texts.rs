//! Duration overflow sentences and exact integer scaling: a duration the
//! stored lanes cannot carry names the lanes its producer handed the
//! constructor, a float lane past `long` names its double, a combined
//! lane past `long` is the add/subtract sentence, and an integer factor
//! scales each lane exactly. Every expectation is the reference engine's
//! answer.

use crate::common;

use common::fixtures::connection;
use common::rows::text;

/// A duration the stored lanes cannot carry names the lanes its producer
/// handed the constructor, a float lane past `long` names its double,
/// and an integer factor scales each lane exactly.
#[test]
fn overflow_texts_and_exact_integer_scaling() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN duration({months: 9200000000000000000})",
            "semantic error: NumberOutOfRange: Invalid value for duration, will cause overflow. Value was months=9200000000000000000, days=0, seconds=0, nanos=0",
        ),
        (
            "RETURN duration('P1D') * 1e17",
            "semantic error: NumberOutOfRange: Invalid value for duration, will cause overflow. Value was months=0, days=100000000000000000, seconds=0, nanos=0",
        ),
        (
            "RETURN duration('P1D') * 9223372036854775807",
            "semantic error: NumberOutOfRange: Invalid value for duration, will cause overflow. Value was months=0, days=9223372036854775807, seconds=0, nanos=0",
        ),
        (
            "RETURN duration('PT9223372036854775807S') + duration('PT1S')",
            "semantic error: NumberOutOfRange: Can not add duration PT2562047788015215H30M7S and PT1S without causing overflow.",
        ),
        (
            "RETURN duration('P4000000000000M')",
            "semantic error: NumberOutOfRange: Invalid value for duration, will cause overflow. Value was months=4000000000000, days=0, seconds=0, nanos=0",
        ),
        (
            "RETURN duration({months: 1e19})",
            "semantic error: NumberOutOfRange: Invalid value for duration, will cause overflow. Value was 1.0E19",
        ),
    ] {
        let err = c.query(query).expect_err("the query must fail");
        assert_eq!(err.to_string(), expected, "{query}");
        // The reference reports every one of these as an `ArgumentError`.
        common::rows::assert_error_class(&err, "ArgumentError", query);
    }
    for (query, expected) in [
        (
            "RETURN toString(duration('PT0.000000001S') * 9007199254740993) AS c",
            "PT2501H59M59.254740993S",
        ),
        (
            "RETURN toString(duration('PT0.000000003S') * 3074457345618258602) AS c",
            "PT2562047H47M16.854775806S",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

/// An overflowing duration string literal is a run-time `ArgumentError`
/// (the reference constructs it per row), not a compile-time rejection:
/// a statement that never reaches it never fails.
#[test]
fn an_overflowing_duration_literal_fails_only_when_evaluated() {
    let mut c = connection();
    assert_eq!(
        c.query("UNWIND [] AS x RETURN duration('PT9223372036854775808S') AS d")
            .expect("no row reaches the literal")
            .rows
            .len(),
        0
    );
}
