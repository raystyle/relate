//! The signed-year width rule of the temporal constructors' string
//! argument: ISO 8601's expanded spelling carries its sign and one to
//! nine digits — the reference engine's own year-field bound
//! (live-verified 2026.10.1: `date('+999999999-01-01')` parses there,
//! `date('+1000000000-01-01')` answers 22007), and a width rule, not a
//! value rule — the zero-padded `+0999999999-01-01` (ten digits, value
//! in range) rejects beside the value-overflow `+2147483647-01-01`,
//! where this engine's far-year civil walk read any `i64` year the
//! digits named. The cap holds the civil body inside ±999999999, the
//! range its far-year story was probed inside; the unsigned four-digit
//! years and the signed years inside the cap keep parsing. The
//! week-date form reads its year through the same admission (its row
//! used to read any `i32` width): the over-wide and unsigned-short
//! week years reject there too, while the signed short week year
//! keeps its ISO arithmetic.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

/// The reported shape plus the neighborhood sharing the civil walk:
/// the ten-digit years on both signs, the value-overflow and padded
/// spellings, the eleven-digit year, and the far-year datetime bodies
/// with their zone spellings — each answers the kind's own rejection.
#[test]
fn signed_years_past_nine_digits_error_per_kind() {
    let mut c = connection();
    for (call, rejection) in [
        (
            "RETURN date('+1000000000-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('+2000000000-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('+2147483647-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('+10000000000-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('+0999999999-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('-1000000000-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('-0999999999-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN localdatetime('+1000000000-01-01T00:00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN datetime('+1000000000-01-01T00:00:00Z') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN datetime('+1000000000-01-01T00:00:00+01:00') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN datetime('+1000000000-01-01T00:00:00[Europe/Stockholm]') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN date('+0000002024-W01-1') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('-0000002024-W01-1') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('+1000000000-W01-1') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        // The unsigned short week year: the week row's own four-digit
        // rule, aligned with the reference engine by the same
        // admission.
        (
            "RETURN date('999-W01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
    ] {
        let err = err_text(c.query(call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
}

/// A string the planner cannot fold — a stored property — reaches the
/// same parse at run time and is refused with the same text.
#[test]
fn a_signed_far_year_from_a_property_is_rejected() {
    let mut c = connection();
    c.query("CREATE (:D {s: '+1000000000-01-01'})").unwrap();
    let err = err_text(c.query("MATCH (d:D) RETURN date(d.s) AS c"));
    assert!(err.contains("Text cannot be parsed to a Date"), "{err}");
}

/// The controls: the nine-digit years at the bound on both signs, the
/// padded spellings inside the cap (their value reads, not their
/// width), the documented expanded form, the signed short year, and
/// the four-digit unsigned years.
#[test]
fn signed_years_inside_the_cap_keep_parsing() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(date('+999999999-01-01')) AS c",
            "+999999999-01-01",
        ),
        (
            "RETURN toString(date('-999999999-01-01')) AS c",
            "-999999999-01-01",
        ),
        (
            "RETURN toString(date('+0010000-01-01')) AS c",
            "+10000-01-01",
        ),
        ("RETURN toString(date('+10000-01-01')) AS c", "+10000-01-01"),
        ("RETURN toString(date('+999-01-01')) AS c", "0999-01-01"),
        ("RETURN toString(date('9999-12-31')) AS c", "9999-12-31"),
        (
            "RETURN toString(localdatetime('+999999999-01-01T00:00')) AS c",
            "+999999999-01-01T00:00:00",
        ),
        (
            "RETURN toString(datetime('+999999999-01-01T00:00:00Z')) AS c",
            "+999999999-01-01T00:00:00Z",
        ),
        // The week form's controls: the four-digit years, and the
        // signed short week year — week one of ISO year 999 begins in
        // December 998, the reference engine's own answer.
        ("RETURN toString(date('2024-W01-1')) AS c", "2024-01-01"),
        ("RETURN toString(date('+999-W01-1')) AS c", "0998-12-31"),
        ("RETURN toString(date('2015W011')) AS c", "2014-12-29"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}
