//! The unsigned-year width rule of the temporal constructors' string
//! argument: a year past 9999 is ISO 8601's expanded form, which carries
//! its sign, so an unsigned year is at most four digits — found by
//! differential testing against the reference engine, where
//! `date('10000-01-01')` answered `+10000-01-01` and the reference engine
//! rejects the text (`Text cannot be parsed to a Date`). The signed
//! expanded form and the four-digit years keep parsing.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

/// The reported shape plus the neighborhood sharing the civil date walk:
/// other unsigned widths, a zero-padded five-digit run, and the far-year
/// datetime bodies — each answers the kind's own rejection.
#[test]
fn unsigned_years_past_four_digits_error_per_kind() {
    let mut c = connection();
    for (call, rejection) in [
        (
            "RETURN date('10000-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('99999-12-31') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('010000-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('999999999-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN localdatetime('10000-01-01T00:00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN localdatetime('999999999-01-01T00:00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN datetime('10000-01-01T00:00:00Z') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN datetime('999999999-01-01T00:00:00Z') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
    ] {
        let err = err_text(c.query(call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
}

/// A string the planner cannot fold — a stored property — reaches the
/// same parse at run time and is refused with the same text.
#[test]
fn an_unsigned_expanded_year_from_a_property_is_rejected() {
    let mut c = connection();
    c.query("CREATE (:D {s: '10000-01-01'})").unwrap();
    let err = err_text(c.query("MATCH (d:D) RETURN date(d.s) AS c"));
    assert!(err.contains("Text cannot be parsed to a Date"), "{err}");
}

/// The controls: the signed expanded form on either side of the year
/// range, the four-digit years at the range's edges, and the signed
/// four-digit spelling keep parsing.
#[test]
fn signed_expanded_and_four_digit_years_keep_parsing() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN toString(date('+10000-01-01')) AS c", "+10000-01-01"),
        ("RETURN toString(date('-10000-01-01')) AS c", "-10000-01-01"),
        (
            "RETURN toString(date('+999999999-01-01')) AS c",
            "+999999999-01-01",
        ),
        ("RETURN toString(date('9999-12-31')) AS c", "9999-12-31"),
        ("RETURN toString(date('0001-01-01')) AS c", "0001-01-01"),
        ("RETURN toString(date('+2024-01-01')) AS c", "2024-01-01"),
        (
            "RETURN toString(localdatetime('+10000-01-01T00:00:00')) AS c",
            "+10000-01-01T00:00:00",
        ),
        (
            "RETURN toString(datetime('+10000-01-01T00:00:00Z')) AS c",
            "+10000-01-01T00:00:00Z",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}
