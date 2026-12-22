//! The zoned datetime literal's date-only guard: a `datetime` string
//! that names its zone — designator, offset, or bracket — names a time
//! part too (live-verified 2026.10.1: `datetime('2024-02-29Z')`, its
//! lowercase twin, `+01:00`, and a bracketed zone beside a date-only
//! body all answer the cannot-parse family in the reference engine),
//! where this engine read the date-only body as midnight and completed
//! the zone beside it. The zone-less date-only body keeps its
//! UTC-midnight reading, the time-bearing bodies keep every zone
//! spelling, the kinds that never took the form keep their rejections,
//! and the guard answers the same at run time, where a property read
//! reaches the parse per row. An empty time part names no time part —
//! the body split's own classification — so a zone beside
//! `2024-02-29T` rejects like the separator-less spelling, while the
//! zone-less empty part keeps its midnight reading.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

/// Every zone spelling beside a date-only body answers the datetime
/// kind's cannot-parse text: the designator either case, the dashed and
/// compact numeric offsets, the bracketed zone with and without a
/// supplied offset, the compact and week-date bodies, the far-year
/// civil body, an empty time part, and a tail behind the designator —
/// the whole-literal rejection, not the offset grammar's own error.
#[test]
fn a_zone_named_beside_a_date_only_body_is_unparseable() {
    let mut c = connection();
    for query in [
        "RETURN datetime('2024-02-29Z') AS c",
        "RETURN datetime('2024-02-29z') AS c",
        "RETURN datetime('2024-02-29+01:00') AS c",
        "RETURN datetime('2024-02-29+0130') AS c",
        "RETURN datetime('2024-02-29[Europe/Stockholm]') AS c",
        "RETURN datetime('2024-02-29[UTC]') AS c",
        "RETURN datetime('2024-02-29+01:00[Europe/Stockholm]') AS c",
        "RETURN datetime('20240229Z') AS c",
        "RETURN datetime('20240229z') AS c",
        "RETURN datetime('2024-W01-1Z') AS c",
        "RETURN datetime('+10000-01-01Z') AS c",
        "RETURN datetime('2024-02-29Zjunk') AS c",
        "RETURN datetime('2024-02-29TZ') AS c",
        "RETURN datetime('2024-02-29T+01:00') AS c",
        "RETURN datetime('2024-02-29T[Europe/Stockholm]') AS c",
    ] {
        let err = err_text(c.query(query));
        assert_eq!(
            err, "syntax error: Text cannot be parsed to a DateTime",
            "{query}: {err}"
        );
    }
}

/// The controls the guard must not disturb: the zone-less date-only
/// body keeps its UTC-midnight reading, a time-bearing body keeps every
/// zone spelling, and the kinds that never took the form keep their
/// whole-literal rejections — the `date` kind's zone-bearing text, the
/// local kinds' designator and offset, and the `time` kind's
/// designator-only body.
#[test]
fn the_neighborhood_keeps_its_behavior() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(datetime('2024-02-29')) AS c",
            "2024-02-29T00:00:00Z",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15Z')) AS c",
            "2024-02-29T10:15:00Z",
        ),
        (
            "RETURN toString(datetime('2024-02-29t10:15z')) AS c",
            "2024-02-29T10:15:00Z",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15[Europe/Stockholm]')) AS c",
            "2024-02-29T10:15:00+01:00[Europe/Stockholm]",
        ),
        // The zone-less empty time part keeps its midnight reading (the
        // guard answers only a literal that names its zone).
        (
            "RETURN toString(datetime('2024-02-29T')) AS c",
            "2024-02-29T00:00:00Z",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
    for (query, rejection) in [
        (
            "RETURN date('2024-02-29Z') AS c",
            "syntax error: Text cannot be parsed to a Date",
        ),
        (
            "RETURN localdatetime('2024-02-29Z') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN localdatetime('2024-02-29+01:00') AS c",
            "syntax error: Text cannot be parsed to a LocalDateTime",
        ),
        (
            "RETURN time('Z') AS c",
            "syntax error: Text cannot be parsed to a Time",
        ),
    ] {
        let err = err_text(c.query(query));
        assert_eq!(err, rejection, "{query}: {err}");
    }
}

/// A string the planner cannot fold — a stored property — reaches the
/// same parse at run time and answers the same rejection there.
#[test]
fn a_date_only_zoned_string_from_a_property_rejects_at_run_time() {
    let mut c = connection();
    c.query("CREATE (:D {s: '2024-02-29Z'})").unwrap();
    let err = err_text(c.query("MATCH (d:D) RETURN datetime(d.s) AS c"));
    assert_eq!(
        err, "type error: Text cannot be parsed to a DateTime",
        "{err}"
    );
}
