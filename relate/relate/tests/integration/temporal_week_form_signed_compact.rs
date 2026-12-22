//! The compact week-date spelling's sign rule at the query boundary:
//! the reference engine rejects a sign on that spelling — a day digit
//! present — entirely (live-verified 2026.10.1 and 2026.10.2 —
//! `date('+2026W011')`, `date('+2015W011')`, the far
//! `date('+10000W011')` and the negative `date('-0001W011')` all
//! answer its unparseable text there), where the two sibling
//! spellings keep the sign — the dashed form and the compact
//! week-alone one, ISO 8601's expanded year. This engine's week row
//! read the sign through the same year admission the dashed spelling
//! uses (and the flexible ladder's `+`-stripped twin re-read the `+`
//! spellings as their unsigned selves); the with-day compact
//! spellings answer the kind's own unparseable-text rejection now,
//! per kind and per sign.
//!
//! Both vocabularies are the unit layer's shared tables
//! (`relate_test_support::temporal`) — the same rows the parse-level
//! tests read, each layer answering its own surface: a planner-folded
//! literal re-classes the parse's runtime rejection to the
//! `syntax error:` text, where the run-time property read keeps the
//! runtime class. Only the clock-bearing renderings — the full clock
//! and zone spellings the unit layer's `iso_string` cannot express —
//! are this layer's own.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};
use relate_test_support::temporal::{
    week_form_rejection_text, WEEK_FORM_DATE_CONTROLS, WEEK_FORM_SIGNED_COMPACT_DATE_REJECTIONS,
};

/// The sign × kind matrix from the one shared rejection table: the
/// with-day compact spellings on both signs, in-range and far and
/// zero-padded years, on every date-bearing kind — each answering the
/// kind's own rejection through the folded literal's syntax-error
/// class.
#[test]
fn signed_compact_week_date_spellings_error_per_kind() {
    let mut c = connection();
    for (kind, text) in WEEK_FORM_SIGNED_COMPACT_DATE_REJECTIONS {
        let call = format!("RETURN {kind}('{text}') AS c");
        let rejection = format!("syntax error: {}", week_form_rejection_text(kind));
        let err = err_text(c.query(&call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
}

/// A string the planner cannot fold — a stored property — reaches the
/// same parse at run time and keeps the runtime class.
#[test]
fn a_signed_compact_week_date_year_from_a_property_is_rejected() {
    let mut c = connection();
    c.query("CREATE (:D {s: '+2026W011'})").unwrap();
    let err = err_text(c.query("MATCH (d:D) RETURN date(d.s) AS c"));
    assert!(err.contains("Text cannot be parsed to a Date"), "{err}");
}

/// The accepted values surface through the query boundary: the
/// date-value rows from the one shared table (`toString` of a date
/// renders exactly the unit layer's `iso_string`) — the unsigned
/// forms and both sign-keeping sibling spellings — and this layer's
/// own clock-bearing renderings.
#[test]
fn week_forms_with_their_signs_keep_parsing() {
    let mut c = connection();
    for (literal, expected) in WEEK_FORM_DATE_CONTROLS {
        let query = format!("RETURN toString(date('{literal}')) AS c");
        assert_eq!(text(&mut c, &query), *expected, "{query}");
    }
    for (query, expected) in [
        (
            "RETURN toString(localdatetime('+0999W01T12:00')) AS c",
            "0998-12-31T12:00:00",
        ),
        (
            "RETURN toString(localdatetime('-0001W01T12:00')) AS c",
            "-0001-01-04T12:00:00",
        ),
        (
            "RETURN toString(localdatetime('+999-W01-1T12:00')) AS c",
            "0998-12-31T12:00:00",
        ),
        (
            "RETURN toString(datetime('+2024-W01-1T12:00Z')) AS c",
            "2024-01-01T12:00:00Z",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}
