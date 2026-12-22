//! The date half's sign and field-count grammar, as the reference engine
//! reads it: at most one leading sign character before the year (a
//! second — `++2024-01-01`, `+-2024-01-01` — is not a year, where the
//! engine used to read the remainder's own sign), and exactly three dash
//! fields (a fourth — `2024-01-01-05` — has no slot and was silently
//! dropped, the literal answering `2024-01-01`). Both ladders decline the
//! shapes; the far-year datetime spellings reject the same way through
//! the civil wall body; the single-sign and three-field controls keep
//! parsing. The week-date forms' day of week is 1..=7, as the map
//! constructors' is.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, run, text};

#[test]
fn double_sign_and_fourth_dash_date_fields_error() {
    let mut c = connection();
    for (call, rejection) in [
        (
            "RETURN date('++2024-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('+-2024-01-01') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN date('2024-01-01-05') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN localdatetime('+999999999-01-01-05T12:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN datetime('+999999999-01-01-05T12:00Z') AS c",
            "syntax error: Text cannot be parsed to a DateTime",
        ),
    ] {
        let err = err_text(c.query(call));
        assert_eq!(err, rejection, "{call}: {err}");
    }
    // The single-sign, three-field controls keep parsing.
    for (query, expected) in [
        ("RETURN toString(date('+2024-01-01')) AS c", "2024-01-01"),
        ("RETURN toString(date('-2024-01-01')) AS c", "-2024-01-01"),
        ("RETURN toString(date('+10000-01-01')) AS c", "+10000-01-01"),
        ("RETURN toString(date('2024-01-01')) AS c", "2024-01-01"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

/// The week-date string form's day of week is 1..=7, as the map
/// constructors' `dayOfWeek` is: day 0 is no Sunday and 8 or 9 no wrapped
/// Monday or Tuesday, in every spelling and kind. The string form is a
/// syntax error and the map form an argument error (live-verified
/// 2026.11.0 on the reference engine); a per-row string keeps the
/// runtime type class.
#[test]
fn week_date_day_of_week_outside_one_to_seven_errors_per_kind() {
    let mut c = connection();
    let rejection =
        |class: &str| format!("{class} error: Invalid value for DayOfWeek (valid values 1 - 7): 0");
    for call in ["date('2026W010')", "datetime('2026-W01-0T10:00:00Z')"] {
        let err = err_text(c.query(&format!("RETURN {call} AS c")));
        assert_eq!(err, rejection("syntax"), "{call}");
    }
    run(&mut c, "CREATE (:D {s: '2026W010'})");
    let per_row = err_text(c.query("MATCH (d:D) RETURN date(d.s) AS c"));
    assert_eq!(
        per_row,
        rejection("type"),
        "per-row value keeps the runtime class"
    );
    let mapped = err_text(c.query("RETURN date({year: 2026, week: 1, dayOfWeek: 0}) AS c"));
    assert_eq!(mapped, rejection("semantic"), "map form");
    assert_eq!(
        text(&mut c, "RETURN toString(date('2026-W01-7')) AS c"),
        "2026-01-04"
    );
}
