//! The expanded-year grammar of the temporal constructors' date-part
//! spellings: every year slot on the flexible ladder's completion and
//! ordinal rows reads through the one admission, so ISO 8601's
//! expanded year — a sign plus one to nine digits, an unsigned year
//! exactly four — parses at any width where the ladder's own fixed
//! shapes declined or misread it. The date-value and rejection
//! vocabularies are the shared tables both test layers derive their
//! rows from (`relate_test_support::temporal`'s, so the crates cannot
//! drift); the rows local to this layer are the clock-bearing bodies,
//! the component accessors, and the run-time property read. A year
//! outside chrono's range answers through the civil fields
//! (ADR-0683's far half), which also stop zero-padding a negative far
//! year's digits: the reference prints a far year at its own width on
//! both signs (live-verified against a local reference instance, Neo4j
//! Enterprise 2026.10.2, 2026-12-05).

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};
use relate_test_support::temporal::{EXPANDED_YEAR_DATE_REJECTIONS, EXPANDED_YEAR_DATE_VALUES};

/// The shared table's date rows: every widened spelling answers the
/// reference's exact value through the one admission.
#[test]
fn expanded_year_spellings_answer_the_reference_values() {
    let mut c = connection();
    for (spelling, expected) in EXPANDED_YEAR_DATE_VALUES {
        let query = format!("RETURN toString(date('{spelling}')) AS c");
        assert_eq!(text(&mut c, &query), *expected, "{query}");
    }
}

/// The shared table's rejections: every width and slot rule the
/// reference declines stays the kind's own unparseable text at the
/// query boundary.
#[test]
fn expanded_year_spellings_rejections_answer_the_kinds_own_text() {
    let mut c = connection();
    for spelling in EXPANDED_YEAR_DATE_REJECTIONS {
        let call = format!("RETURN date('{spelling}') AS c");
        let err = err_text(c.query(&call));
        assert_eq!(
            err, "syntax error: Text cannot be parsed to a Date",
            "{call}: {err}"
        );
    }
}

/// The clock-bearing bodies keep the expanded year through their own
/// kinds and zone spellings — this layer's local rows (live-verified
/// 2026.10.2 against a local reference instance:
/// `localdatetime('+10000-01T00:00')` answers +10000-01-01T00:00:00,
/// `datetime('-0123-01T00:00Z')` -0123-01-01T00:00:00Z and
/// `datetime('+999999996-366T00:00:00+01:00')`
/// +999999996-12-31T00:00:00+01:00 there).
#[test]
fn clock_bearing_kinds_keep_the_expanded_year() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(localdatetime('+10000-01T00:00')) AS c",
            "+10000-01-01T00:00:00",
        ),
        (
            "RETURN toString(localdatetime('-0123-01T00:00')) AS c",
            "-0123-01-01T00:00:00",
        ),
        (
            "RETURN toString(localdatetime('+999999999-01T00:00')) AS c",
            "+999999999-01-01T00:00:00",
        ),
        (
            "RETURN toString(datetime('-0123-01T00:00Z')) AS c",
            "-0123-01-01T00:00:00Z",
        ),
        (
            "RETURN toString(datetime('+999999999-01T00:00Z')) AS c",
            "+999999999-01-01T00:00:00Z",
        ),
        (
            "RETURN toString(datetime('+999999996-366T00:00:00+01:00')) AS c",
            "+999999996-12-31T00:00:00+01:00",
        ),
        (
            "RETURN toString(localdatetime('+10000T00:00')) AS c",
            "+10000-01-01T00:00:00",
        ),
        (
            "RETURN toString(localdatetime('-2024T00:00')) AS c",
            "-2024-01-01T00:00:00",
        ),
        (
            "RETURN toString(datetime('+999999999T00:00Z')) AS c",
            "+999999999-01-01T00:00:00Z",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

/// The ten-digit bound, rejected on the clock-bearing kinds — the
/// widened grammar's own width rule at the query boundary (the
/// date-only bound rides the shared rejection table).
#[test]
fn the_ten_digit_bound_is_rejected_on_the_clock_bearing_kinds() {
    let mut c = connection();
    for (call, rejection) in [
        (
            "RETURN localdatetime('+1234567890-01T00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN datetime('+1234567890-01T00:00Z') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
    ] {
        let err = err_text(c.query(call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
}

/// The component accessors agree with the reference on the widened
/// spellings — the year value a zero-padded slot names, not its width.
#[test]
fn expanded_year_components_match_the_reference() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN toString(date('-0123-01').year) AS c", "-123"),
        ("RETURN toString(date('+10000-01').year) AS c", "10000"),
        ("RETURN toString(date('+10000-366').month) AS c", "12"),
        ("RETURN toString(date('+10000-366').day) AS c", "31"),
        ("RETURN toString(date('-216-366').year) AS c", "-216"),
        ("RETURN toString(date('+2016366').year) AS c", "2016366"),
        (
            "RETURN toString(date('+999999996-366').year) AS c",
            "999999996",
        ),
        ("RETURN toString(date('+999999996-366').day) AS c", "31"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

/// A string the planner cannot fold — a stored property — reaches the
/// same parse at run time and answers the runtime class, the widened
/// acceptances included.
#[test]
fn a_widened_spelling_from_a_property_parses_at_run_time() {
    let mut c = connection();
    c.query("CREATE (:D {s: '+10000-01'})").unwrap();
    assert_eq!(
        text(&mut c, "MATCH (d:D) RETURN toString(date(d.s)) AS c"),
        "+10000-01-01"
    );
    c.query("MATCH (d:D) SET d.s = '+1234567890-01'").unwrap();
    let err = err_text(c.query("MATCH (d:D) RETURN date(d.s) AS c"));
    assert!(err.contains("Text cannot be parsed to a Date"), "{err}");
}
