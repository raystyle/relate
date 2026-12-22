//! The year-width rule of the temporal constructors' string argument:
//! the reference engine's years 0000..=9999 carry exactly four digits
//! (its manual's year rule; live-verified 2026.10.1 — `date('999-01-01')`
//! answers 22007 `Text cannot be parsed to a Date` there, and
//! `date('0999-01-01')` parses), so a calendar-date or date-time string
//! whose unsigned year is shorter is the kind's own unparseable-text
//! rejection — where this engine's two year-reading sites, the civil
//! walk and the dashed calendar row, both read the short run as year
//! 999. The signed short year — ISO 8601's expanded spelling — and the
//! four-digit years keep parsing.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

/// The reported shape plus the neighborhood sharing the year-reading
/// paths: other unsigned widths, the one-digit month and day spelling,
/// the year-alone and year-month completions, and the datetime bodies
/// with their zone spellings — each answers the kind's own rejection.
#[test]
fn short_unsigned_years_error_per_kind() {
    let mut c = connection();
    for (call, rejection) in [
        (
            "RETURN date('999-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('099-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('9-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('999-1-1') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('999') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('999-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN localdatetime('999-01-01T00:00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN localdatetime('999-01-01T00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN datetime('999-01-01T00:00:00Z') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN datetime('999-01-01T00:00:00+01:00') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN datetime('999-01-01T00:00:00[Europe/Berlin]') AS c",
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
fn a_short_unsigned_year_from_a_property_is_rejected() {
    let mut c = connection();
    c.query("CREATE (:D {s: '999-01-01'})").unwrap();
    let err = err_text(c.query("MATCH (d:D) RETURN date(d.s) AS c"));
    assert!(err.contains("Text cannot be parsed to a Date"), "{err}");
}

/// The controls: the signed short year (the expanded spelling, either
/// sign, one to four digits), the zero-padded four-digit years at the
/// range's edges, and the one-digit month and day spelling the
/// reference engine also accepts.
#[test]
fn signed_short_years_and_four_digit_years_keep_parsing() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN toString(date('+999-01-01')) AS c", "0999-01-01"),
        ("RETURN toString(date('-999-01-01')) AS c", "-0999-01-01"),
        ("RETURN toString(date('+9-01-01')) AS c", "0009-01-01"),
        ("RETURN toString(date('0999-01-01')) AS c", "0999-01-01"),
        ("RETURN toString(date('0099-01-01')) AS c", "0099-01-01"),
        ("RETURN toString(date('0000-01-01')) AS c", "0000-01-01"),
        ("RETURN toString(date('9999-12-31')) AS c", "9999-12-31"),
        ("RETURN toString(date('2024-1-1')) AS c", "2024-01-01"),
        (
            "RETURN toString(localdatetime('+999-01-01T00:00')) AS c",
            "0999-01-01T00:00:00",
        ),
        (
            "RETURN toString(datetime('+999-01-01T00:00:00Z')) AS c",
            "0999-01-01T00:00:00Z",
        ),
        (
            "RETURN toString(datetime('+999-01-01T00:00:00+01:00')) AS c",
            "0999-01-01T00:00:00+01:00",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}
