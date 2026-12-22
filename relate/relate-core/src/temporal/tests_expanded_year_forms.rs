//! The expanded-year grammar of the flexible ladder's completion and
//! ordinal rows: every year slot reads through the one admission
//! (`admissible_year`'s), so ISO 8601's expanded year — a sign plus one
//! to nine digits, an unsigned year exactly four — parses at any width
//! on the quarter, year-month, dashed ordinal and year-alone
//! spellings, where the ladder's own fixed shapes declined or misread
//! it. The date-value and rejection vocabularies are the shared tables
//! both test layers derive their rows from
//! (`relate_test_support::temporal`'s, so the crates cannot drift);
//! the rows local to this layer are the clock-bearing bodies, whose
//! renderings differ by layer, and the stored-decode seam's replay. A
//! year outside chrono's range answers through the civil fields
//! (ADR-0683's far half), which also stop zero-padding a negative far
//! year's digits: the reference prints a far year at its own width on
//! both signs (live-verified against a local reference instance, Neo4j
//! Enterprise 2026.10.2, 2026-12-05).

use super::*;
use relate_test_support::temporal::{EXPANDED_YEAR_DATE_REJECTIONS, EXPANDED_YEAR_DATE_VALUES};

/// The shared table's date rows: every widened spelling answers the
/// reference's exact value through the one admission.
#[test]
fn the_expanded_year_spellings_answer_the_reference_values() {
    for (text, expected) in EXPANDED_YEAR_DATE_VALUES {
        assert_eq!(
            parse_iso("date", text).unwrap().iso_string(),
            *expected,
            "date('{text}')"
        );
    }
}

/// The shared table's rejections: every width and slot rule the
/// reference declines stays the kind's own unparseable text.
#[test]
fn the_expanded_year_spellings_rejections_answer_the_kinds_own_text() {
    for text in EXPANDED_YEAR_DATE_REJECTIONS {
        assert_eq!(
            parse_iso("date", text).unwrap_err().to_string(),
            "type error: Text cannot be parsed to a Date",
            "date('{text}')"
        );
    }
}

/// The clock-bearing bodies keep the expanded year through their own
/// kinds — this layer's local rows, their renderings differing by
/// layer (live-verified 2026.10.2 against a local reference instance:
/// `localdatetime('+12345-01T00:00')` answers +12345-01-01T00:00:00
/// and `datetime('+999999996-366T00:00Z')` +999999996-12-31T00:00:00Z
/// there, the ten-digit bound rejected on every kind).
#[test]
fn the_clock_bearing_kinds_keep_the_expanded_year() {
    for (kind, text, expected) in [
        ("localdatetime", "+12345-01T00:00", "+12345-01-01T00:00"),
        ("datetime", "+12345-01T00:00Z", "+12345-01-01T00:00Z"),
        (
            "localdatetime",
            "+999999999-01T00:00",
            "+999999999-01-01T00:00",
        ),
        (
            "datetime",
            "-999999999-01T00:00Z",
            "-999999999-01-01T00:00Z",
        ),
        (
            "localdatetime",
            "+999999996-366T00:00",
            "+999999996-12-31T00:00",
        ),
        (
            "datetime",
            "+999999996-366T00:00Z",
            "+999999996-12-31T00:00Z",
        ),
        ("localdatetime", "+10000T00:00", "+10000-01-01T00:00"),
        ("localdatetime", "-2024T00:00", "-2024-01-01T00:00"),
        ("datetime", "-2024T00:00Z", "-2024-01-01T00:00Z"),
        (
            "localdatetime",
            "+999999999T00:00",
            "+999999999-01-01T00:00",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            expected,
            "{kind}('{text}')"
        );
    }
    for (kind, text) in [
        ("date", "+1234567890-01"),
        ("localdatetime", "+1234567890-01T00:00"),
        ("datetime", "+1234567890-01T00:00Z"),
    ] {
        assert!(
            parse_iso(kind, text).is_err(),
            "{kind}('{text}') must be unparseable"
        );
    }
}

/// The stored-decode seam replays a year the widened rows' literal
/// seam declines, the widths the literal's gate the same way the
/// dashed calendar's replay already carries (the decode entry's own
/// documented contract): the ten-digit years the admission rejects
/// parse here on every widened spelling, and the unsigned
/// three-digit year-month the old fixed shape never read replays its
/// digits the way the dashed spelling's does.
#[test]
fn the_stored_decode_replays_the_widened_rows_far_years() {
    for (kind, text, expected) in [
        ("date", "+1000000000-01", "+1000000000-01-01"),
        ("date", "+1000000000-366", "+1000000000-12-31"),
        ("date", "+1000000000Q1", "+1000000000-01-01"),
        ("date", "+1000000000", "+1000000000-01-01"),
        ("date", "999-01", "0999-01-01"),
        (
            "localdatetime",
            "+1000000000-01T00:00",
            "+1000000000-01-01T00:00",
        ),
        (
            "datetime",
            "+1000000000-01T00:00Z",
            "+1000000000-01-01T00:00Z",
        ),
    ] {
        let kind = TemporalKind::from_name(kind).expect("the test's kind spellings are canonical");
        assert_eq!(
            parse_stored_iso(kind, text).unwrap().iso_string(),
            expected,
            "stored {kind:?}('{text}')"
        );
    }
}
