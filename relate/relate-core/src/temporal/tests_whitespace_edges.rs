//! The temporal literal's whitespace rules, the one home of the domain:
//! the whole-string rule (no surrounding whitespace, REL8-2608), the
//! space date-time separator's rejection (REL8-772), the designator- and
//! zone-cut-edge rule (REL8-2860), and the field-interior rule — extracted from `tests_parse.rs` when the domain
//! outgrew that file's own.

use super::test_support::padded_forms;
use super::*;

use relate_test_support::temporal::{
    week_form_rejection_text, DESIGNATOR_EDGE_REJECTIONS, FIELD_INTERIOR_REJECTIONS,
};

/// One shared table loop of the parse-level layer: every `(kind, text)`
/// row is the kind's own cannot-parse rejection
/// ([`week_form_rejection_text`]) — the shape both whitespace tables
/// ([`FIELD_INTERIOR_REJECTIONS`], [`DESIGNATOR_EDGE_REJECTIONS`]) are
/// read through, the way the end-to-end layer reads them through its
/// own `assert_rows_rejected`.
fn assert_rows_rejected(rows: &[(&str, &str)]) {
    for (kind, text) in rows {
        assert_eq!(
            parse_iso(kind, text).unwrap_err().to_string(),
            format!("type error: {}", week_form_rejection_text(kind)),
            "{kind}('{text}')"
        );
    }
}

/// REL8-772: only `T` separates date from time. A space-separated text
/// is rejected for both datetime kinds with the kind's own rejection
/// text (Neo4j rejects it); the `T` spelling keeps parsing, its value
/// pinned like every sibling loop in this file.
#[test]
fn a_space_separator_is_rejected_for_datetime_kinds() {
    for (kind, camel, iso) in [
        ("datetime", "DateTime", "2024-01-02T03:04:05Z"),
        ("localdatetime", "LocalDateTime", "2024-01-02T03:04:05"),
    ] {
        assert_eq!(
            parse_iso(kind, "2024-01-02 03:04:05")
                .unwrap_err()
                .to_string(),
            format!("type error: Text cannot be parsed to a {camel}"),
            "{kind} accepted a space separator"
        );
        assert_eq!(
            parse_iso(kind, "2024-01-02T03:04:05").unwrap().iso_string(),
            iso,
            "{kind} rejected the T separator"
        );
    }
}

/// REL8-2608: the ISO temporal grammar admits no surrounding whitespace —
/// `date(' 2024-02-29')` used to parse as 2024-02-29 (the literal-entry
/// trim silently removed the space) where the reference engine rejects
/// the text. Every constructor family that takes a string answers the
/// kind's own unparseable-text rejection, on either side, on both, and
/// for every whitespace glyph; the canonical spellings keep parsing.
#[test]
fn surrounding_whitespace_is_rejected_for_every_temporal_kind() {
    // The unit-level renderings: the clock kinds' rejection is
    // `Error::ty` (the planner's static-construction check re-classes it
    // to the SyntaxError class a literal answers at the query level);
    // the duration family keeps its ArgumentError class everywhere.
    for (kind, sample, rejection) in [
        (
            "date",
            "2024-02-29",
            "type error: Text cannot be parsed to a Date",
        ),
        (
            "datetime",
            "2024-02-29T12:00:00Z",
            "type error: Text cannot be parsed to a DateTime",
        ),
        (
            "localdatetime",
            "2024-02-29T12:00:00",
            "type error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "time",
            "12:00:00+01:00",
            "type error: Text cannot be parsed to a Time",
        ),
        (
            "localtime",
            "12:00:00",
            "type error: Text cannot be parsed to a LocalTime",
        ),
        (
            "duration",
            "P1D",
            "semantic error: Text cannot be parsed to a Duration",
        ),
    ] {
        for padded in padded_forms(sample) {
            assert_eq!(
                parse_iso(kind, &padded).unwrap_err().to_string(),
                rejection,
                "{kind}('{padded}')"
            );
        }
        // The canonical spelling keeps parsing.
        assert!(parse_iso(kind, sample).is_ok(), "{kind}('{sample}')");
    }
}

/// Whitespace between a literal's fields — after a `-`/`:` separator,
/// after a time kind's leading `T`, inside an offset or fraction — is
/// the reference engine's cannot-parse family on every string-taking
/// kind and form, where chrono's numeric fields used to skip it. The
/// rows are the one shared table ([`FIELD_INTERIOR_REJECTIONS`]) the
/// end-to-end layer derives its rows from too; the duration scanner was
/// always whitespace-strict (`P 1D`), and the canonical spellings keep
/// parsing.
#[test]
fn whitespace_between_fields_is_unparseable() {
    assert_rows_rejected(FIELD_INTERIOR_REJECTIONS);
    assert_eq!(
        parse_iso("duration", "P 1D").unwrap_err().to_string(),
        "semantic error: Text cannot be parsed to a Duration"
    );
    for (kind, text, iso) in [
        ("date", "2024-02-29", "2024-02-29"),
        ("date", "2024-1-1", "2024-01-01"),
        ("time", "T12:00", "12:00Z"),
        ("localtime", "T12:00", "12:00"),
        ("localtime", "12:00:30.5", "12:00:30.5"),
        (
            "datetime",
            "2024-02-29T12:00+02:00",
            "2024-02-29T12:00+02:00",
        ),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            iso,
            "{kind}('{text}')"
        );
    }
}

/// Whitespace inside a zone bracket is the zone lookup's own rejection,
/// not the cannot-parse family: the guard reads only the text before
/// the bracket.
#[test]
fn whitespace_inside_a_zone_bracket_is_the_zone_lookups_rejection() {
    let err = parse_iso("datetime", "2024-02-29T12:00[Europe/ Stockholm]")
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown timezone"), "{err}");
}

/// Whitespace against the date-time designator or the zone cut is the
/// reference engine's cannot-parse family, where the part trim the
/// date-time split once applied silently removed it:
/// before the designator (`…02-29 T10:15`, the trim) or after it
/// (`…T 10:15`, the time ladder's leading-space skip), either separator
/// case, on both datetime kinds; and against the offset/bracket cut
/// that produced the body — a date-only body's end (`…02-29 Z`, the
/// date-only trim) or the time part's end (`…T10:15 Z`, already the
/// time ladder's too-long rejection before the rule). The rows are the
/// one shared table ([`DESIGNATOR_EDGE_REJECTIONS`]) the end-to-end
/// layer derives its rows from too; the time-bearing acceptance
/// controls stay layer-local.
#[test]
fn whitespace_at_the_designator_and_zone_cut_edges_is_unparseable() {
    assert_rows_rejected(DESIGNATOR_EDGE_REJECTIONS);
    // The controls: the time-bearing shapes without the whitespace keep
    // parsing. (The date-only body's zone spellings — `2024-02-29Z` and
    // siblings — are the date-only guard's own rejection on main, not
    // this rule's controls.)
    for (kind, text, iso) in [
        ("localdatetime", "2024-02-29T10:15", "2024-02-29T10:15"),
        ("localdatetime", "2024-W09T12:00", "2024-02-26T12:00"),
        ("datetime", "2024-02-29T10:15Z", "2024-02-29T10:15Z"),
    ] {
        assert_eq!(
            parse_iso(kind, text).unwrap().iso_string(),
            iso,
            "{kind}('{text}')"
        );
    }
}
