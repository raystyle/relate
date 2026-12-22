//! The year-width rule of the temporal constructors' week spellings at
//! the query boundary: the reference engine's years 0000..=9999 carry
//! exactly four digits (its manual's year rule; live-verified
//! 2026.10.1 — `date('10000-W01')` and `date('999-W01')` answer its
//! unparseable text there, while `date('0999-W01')`, the signed
//! `+10000-W01` and the negative `-0001-W01` parse), so a week or
//! week-date string whose unsigned year is wider or narrower than four
//! digits is the kind's own unparseable-text rejection — where this
//! engine's week reader took the unsigned run at any width and dropped
//! a leading `-` with its split.
//!
//! The row vocabulary deliberately mirrors the unit layer's
//! (`temporal/tests_week_forms.rs`) — the same neighborhood pinned at
//! both layers, each answering its own surface: a planner-folded
//! literal re-classes the parse's runtime rejection to the
//! `syntax error:` text, where the unit layer's `parse_iso` answers
//! the runtime `type error:` class; the run-time property read keeps
//! the runtime class. The date-value controls derive from the one
//! shared table the unit layer reads too
//! (`relate_test_support::temporal::WEEK_FORM_DATE_CONTROLS`), so the
//! case vocabulary cannot drift between the crates; only the
//! clock-bearing renderings — the full clock and zone spellings the
//! unit layer's `iso_string` cannot express — are this layer's own.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};
use relate_test_support::temporal::WEEK_FORM_DATE_CONTROLS;

/// The reported shape plus the neighborhood sharing the week reader:
/// both dashed spellings, both compact spellings, the width extremes
/// at both ends, the short unsigned year the calendar forms already
/// decline, and the datetime bodies in their zone spellings — each
/// answering the kind's own rejection through the folded literal's
/// syntax-error class.
#[test]
fn week_form_unsigned_years_outside_four_digits_error_per_kind() {
    let mut c = connection();
    for (call, rejection) in [
        (
            "RETURN date('10000-W01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('10000-W01-1') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('10000W01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('10000W011') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('99999-W01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('999999999W01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('999-W01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('999W01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('99-W01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN localdatetime('10000-W01T00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN localdatetime('10000W011T00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN localdatetime('999-W01T00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN datetime('10000-W01T00:00Z') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN datetime('10000W011T00:00[UTC]') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN datetime('999-W01T00:00+01:00') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
    ] {
        let err = err_text(c.query(call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
}

/// A string the planner cannot fold — a stored property — reaches the
/// same parse at run time and keeps the runtime class.
#[test]
fn a_week_form_year_from_a_property_is_rejected() {
    let mut c = connection();
    c.query("CREATE (:D {s: '10000-W01'})").unwrap();
    let err = err_text(c.query("MATCH (d:D) RETURN date(d.s) AS c"));
    assert!(err.contains("Text cannot be parsed to a Date"), "{err}");
}

/// The accepted values surface through the query boundary: the
/// date-value rows from the one shared table (`toString` of a date
/// renders exactly the unit layer's `iso_string`), and this layer's
/// own clock-bearing renderings — the full clock and the zone
/// spellings. The signed compact week-date spelling `+10000W011` this
/// engine also accepts is a separate divergence (the reference engine
/// rejects the sign there) and is not pinned here.
#[test]
fn week_year_values_render_through_the_query_boundary() {
    let mut c = connection();
    for (literal, expected) in WEEK_FORM_DATE_CONTROLS {
        let query = format!("RETURN toString(date('{literal}')) AS c");
        assert_eq!(text(&mut c, &query), *expected, "{query}");
    }
    for (query, expected) in [
        (
            "RETURN toString(localdatetime('+10000-W01T00:00')) AS c",
            "+10000-01-03T00:00:00",
        ),
        (
            "RETURN toString(localdatetime('-0001-W01T00:00')) AS c",
            "-0001-01-04T00:00:00",
        ),
        (
            "RETURN toString(datetime('+10000-W01T00:00Z')) AS c",
            "+10000-01-03T00:00:00Z",
        ),
        (
            "RETURN toString(datetime('+10000-W01T00:00[UTC]')) AS c",
            "+10000-01-03T00:00:00Z[UTC]",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}
