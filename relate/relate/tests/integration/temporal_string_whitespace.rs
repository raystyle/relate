//! The whitespace rules of the temporal constructors' string argument:
//! the ISO grammar admits no surrounding whitespace, where the engine's
//! literal-entry trim used to silently remove it — found by
//! differential testing against the reference engine — and none may sit
//! against the date-time designator or the zone cut either, where the
//! date-time split's part trim used to remove it. Every family that
//! takes a string (`date`, `datetime`, `localdatetime`, `time`,
//! `localtime`, `duration`) answers the reference engine's own per-kind
//! parse rejection — `Text cannot be parsed to a <Type>` — on either
//! side and on both, and between a literal's fields (`2024- 02-29`,
//! `T 12:00`, `12: 00`); the canonical spellings and the map/component
//! forms are unchanged.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

use relate_test_support::temporal::{
    week_form_rejection_text, DESIGNATOR_EDGE_REJECTIONS, FIELD_INTERIOR_REJECTIONS,
};

/// The reported shapes plus the neighborhood: every constructor family
/// that takes a string, a leading space, a trailing one, both at once,
/// and a non-space whitespace glyph — each answers the kind's own
/// rejection with the reference engine's exact spelling.
#[test]
fn padded_temporal_strings_error_per_kind() {
    let mut c = connection();
    for (call, rejection) in [
        (
            "RETURN date(' 2024-02-29') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('2024-02-29 ') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date(' 2024-02-29 ') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('\\t2024-02-29') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN datetime('2024-02-29 ') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN datetime(' 2024-02-29T12:00:00Z') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
        (
            "RETURN localdatetime('2024-02-29 ') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN localdatetime(' 2024-02-29T12:00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN time(' 12:00:00') AS c",
            "syntax error: Text cannot be parsed to a Time",
        ),
        (
            "RETURN time('12:00:00 ') AS c",
            "syntax error: Text cannot be parsed to a Time",
        ),
        (
            "RETURN localtime('12:00:00 ') AS c",
            "syntax error: Text cannot be parsed to a LocalTime",
        ),
        (
            "RETURN localtime(' 12:00:00') AS c",
            "syntax error: Text cannot be parsed to a LocalTime",
        ),
        (
            "RETURN duration(' P1D') AS c",
            "semantic error: Text cannot be parsed to a Duration",
        ),
        (
            "RETURN duration('P1D ') AS c",
            "semantic error: Text cannot be parsed to a Duration",
        ),
        (
            "RETURN duration(' P1D ') AS c",
            "semantic error: Text cannot be parsed to a Duration",
        ),
    ] {
        let err = err_text(c.query(call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
}

/// The controls: the canonical spellings keep parsing on every family,
/// and the map/component form never sees the rule.
#[test]
fn canonical_temporal_spellings_keep_parsing() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN toString(date('2024-02-29')) AS c", "2024-02-29"),
        (
            "RETURN toString(datetime('2024-02-29T12:00:00Z')) AS c",
            "2024-02-29T12:00:00Z",
        ),
        (
            "RETURN toString(localdatetime('2024-02-29T12:00:00')) AS c",
            "2024-02-29T12:00:00",
        ),
        (
            "RETURN toString(time('12:00:00+01:00')) AS c",
            "12:00:00+01:00",
        ),
        ("RETURN toString(localtime('12:00:00')) AS c", "12:00:00"),
        ("RETURN toString(duration('P1D')) AS c", "P1D"),
        // The map/component form is not the string form: the rule never
        // reaches it.
        (
            "RETURN toString(date({year: 2024, month: 2, day: 29})) AS c",
            "2024-02-29",
        ),
        ("RETURN toString(time('T12:00')) AS c", "12:00:00Z"),
        ("RETURN toString(localtime('T12:00')) AS c", "12:00:00"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

/// Every row of a shared rejection table answers the kind's own
/// unparseable-text rejection at the query level; the connection is
/// returned for the caller's controls.
fn assert_rows_rejected(table: &[(&str, &str)]) -> relate::Connection {
    let mut c = connection();
    for (kind, text) in table {
        let call = format!("RETURN {kind}('{text}') AS c");
        let rejection = format!("syntax error: {}", week_form_rejection_text(kind));
        let err = err_text(c.query(&call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
    c
}

/// Whitespace between a literal's fields answers the kind's own
/// rejection on every string-taking kind and form, the reference
/// engine's exact spelling; the rows are the one shared table
/// (`FIELD_INTERIOR_REJECTIONS`) the parse-level layer derives its rows
/// from too.
#[test]
fn whitespace_between_fields_errors() {
    assert_rows_rejected(FIELD_INTERIOR_REJECTIONS);
}

/// The duration scanner was always whitespace-strict inside, in its own
/// error class — not a row of the clock kinds' shared table.
#[test]
fn whitespace_inside_a_duration_stays_rejected() {
    let mut c = connection();
    assert_eq!(
        err_text(c.query("RETURN duration('P 1D') AS c")),
        "semantic error: Text cannot be parsed to a Duration"
    );
}

/// Whitespace against the date-time designator or the zone cut answers
/// the kind's own rejection with the reference engine's exact spelling,
/// where the date-time split's part trim used to silently remove it:
/// before the designator (`…02-29 T10:15`, the trim) or after it
/// (`…T 10:15`, the time ladder's leading-space skip), either separator
/// case, on both datetime kinds, and against the offset/bracket cut —
/// a date-only body's end (`…02-29 Z`, the date-only trim) or the time
/// part's end (`…T10:15 Z`, already the time ladder's own rejection).
/// The rows are the one shared table (`DESIGNATOR_EDGE_REJECTIONS`)
/// the parse-level unit layer derives its rows from too; the
/// time-bearing acceptance controls stay layer-local.
#[test]
fn designator_and_zone_cut_adjacent_whitespace_errors() {
    let mut c = assert_rows_rejected(DESIGNATOR_EDGE_REJECTIONS);
    // The controls: the time-bearing shapes without the whitespace keep
    // parsing. (The date-only body's zone spellings — `2024-02-29Z` and
    // siblings — are the date-only guard's own rejection on main, not
    // this rule's controls.)
    for (query, expected) in [
        (
            "RETURN toString(localdatetime('2024-02-29T10:15')) AS c",
            "2024-02-29T10:15:00",
        ),
        (
            "RETURN toString(localdatetime('2024-W09T12:00')) AS c",
            "2024-02-26T12:00:00",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15Z')) AS c",
            "2024-02-29T10:15:00Z",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}
