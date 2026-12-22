//! The zoned literal's date-only guard: a `datetime` string that names
//! its zone — designator, offset, or bracket — names a time part too
//! (live-verified 2026.10.1: `datetime('2024-02-29Z')`, its lowercase
//! twin, `+01:00`, and a bracketed zone beside a date-only body all
//! answer the cannot-parse family in the reference engine), where this
//! engine read the date-only body as midnight and completed the zone
//! beside it. The zone-less date-only body keeps its UTC-midnight
//! reading, the time-bearing bodies keep every zone spelling, the kinds
//! that never took the form keep their whole-literal rejections, and
//! the stored decode replays the text an older engine accepted. An
//! empty time part names no time part — the body split's own
//! classification — so a zone beside `2024-02-29T` rejects like the
//! separator-less spelling, while the zone-less empty part keeps its
//! midnight reading.

use super::*;

/// Every zone spelling beside a date-only body — the designator in
/// either case, the dashed and compact numeric offsets, the bracketed
/// zone with and without a supplied offset, the compact date body, the
/// week-date body, and the far-year civil body — answers the datetime
/// kind's cannot-parse text, in either case.
#[test]
fn a_zone_named_beside_a_date_only_body_is_unparseable() {
    for text in [
        "2024-02-29Z",
        "2024-02-29z",
        "2024-02-29+01:00",
        "2024-02-29+0130",
        "2024-02-29[Europe/Stockholm]",
        "2024-02-29[UTC]",
        "2024-02-29+01:00[Europe/Stockholm]",
        "20240229Z",
        "20240229z",
        "2024-W01-1Z",
        "+10000-01-01Z",
        // A tail behind the designator on a date-only body is the same
        // whole-literal rejection, not the offset grammar's own error.
        "2024-02-29Zjunk",
        // An empty time part names no time part — the split's own
        // classification — so a zone beside it rejects like the
        // separator-less spelling (no lone-`T` cliff).
        "2024-02-29TZ",
        "2024-02-29Tz",
        "2024-02-29T+01:00",
        "2024-02-29T[Europe/Stockholm]",
    ] {
        assert_eq!(
            parse_iso("datetime", text).unwrap_err().to_string(),
            "type error: Text cannot be parsed to a DateTime",
            "{text}"
        );
    }
}

/// The controls the guard must not disturb: the zone-less date-only
/// body keeps its UTC-midnight reading, and a time-bearing body keeps
/// every zone spelling — the designator either case, a numeric offset,
/// a bracketed zone, an offset beside a bracket, and a lowercase
/// separator body — in both representations the wall ladder decodes.
#[test]
fn the_zone_less_date_only_body_and_time_bearing_bodies_keep_parsing() {
    assert_eq!(
        parse_iso("datetime", "2024-02-29").unwrap().iso_string(),
        "2024-02-29T00:00Z"
    );
    for text in [
        "2024-02-29T10:15Z",
        "2024-02-29T10:15z",
        "2024-02-29T10:15+01:00",
        "2024-02-29T10:15[Europe/Stockholm]",
        "2024-02-29T10:15+01:00[Europe/Stockholm]",
        "2024-02-29t10:15z",
        "20240229T1015Z",
        "+10000-01-01T00:00Z",
        // The zone-less empty time part keeps its midnight reading (the
        // guard answers only a literal that names its zone).
        "2024-02-29T",
    ] {
        assert!(parse_iso("datetime", text).is_ok(), "{text}");
    }
}

/// The kinds that never took the form keep their whole-literal
/// rejections: the `date` kind's zone-bearing text, the local kinds'
/// designator and offset (the local kinds carry no zone in any case),
/// and the `time` kind's designator-only body (a time string is a
/// time-of-day; a zone alone names none).
#[test]
fn the_other_kinds_keep_their_whole_literal_rejections() {
    for (kind, text) in [
        ("date", "2024-02-29Z"),
        ("date", "2024-02-29z"),
        ("localdatetime", "2024-02-29Z"),
        ("localdatetime", "2024-02-29z"),
        ("localdatetime", "2024-02-29+01:00"),
        ("time", "Z"),
        ("time", "z"),
    ] {
        assert!(parse_iso(kind, text).is_err(), "{kind}('{text}')");
    }
}

/// The stored decode never answers the guard: the value-decode entry
/// replays a text a write seam or an older engine already accepted, so
/// a date-only zoned spelling reads back as the midnight value it
/// always completed to.
#[test]
fn the_stored_decode_replays_a_date_only_zoned_text() {
    assert_eq!(
        parse_stored_iso(TemporalKind::DateTime, "2024-02-29Z")
            .unwrap()
            .iso_string(),
        "2024-02-29T00:00Z"
    );
}
