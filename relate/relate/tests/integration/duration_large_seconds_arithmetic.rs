//! Temporal arithmetic with a duration whose seconds total passes the
//! i64 nanosecond range (about 292 years) answers the reference engine's
//! result instead of "temporal value out of range": the seconds move the
//! instant as whole seconds plus a sub-second remainder, so only a result
//! past the datetime range itself errors. The same span spelled in days
//! always worked and stays byte-identical, as does `duration.inSeconds`
//! over the same dates.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

/// The two reported shapes — a seconds map and `duration.inSeconds`
/// back to year one — at the reference engine's answers, beside the
/// subtract twin and the civil and calendar-zoned arms that share the
/// seconds tail.
#[test]
fn seconds_past_the_nanosecond_range_move_the_value() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(datetime('2024-02-29T10:15:30+02:00') + duration({seconds: -63800000000})) AS c",
            "0002-06-03T12:02:10+02:00",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15:30+02:00') + duration.inSeconds(date('2024-02-29'), date('0001-01-01'))) AS c",
            "0001-01-01T10:15:30+02:00",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15:30+02:00') - duration({seconds: 63800000000})) AS c",
            "0002-06-03T12:02:10+02:00",
        ),
        (
            "RETURN toString(localdatetime('2024-02-29T10:15:30') + duration({seconds: -63800000000})) AS c",
            "0002-06-03T12:02:10",
        ),
        (
            "RETURN toString(localdatetime('2024-02-29T10:15:30') - duration({seconds: 63800000000})) AS c",
            "0002-06-03T12:02:10",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15:30Z') + duration({seconds: 251000000000})) AS c",
            "9978-01-14T00:28:50Z",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

/// The shapes both engines already agreed on stay unchanged: the same
/// span spelled in days, `duration.inSeconds` itself, and the date and
/// time arms, which never carried the seconds as one nanosecond total.
#[test]
fn agreeing_duration_shapes_are_unchanged() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(datetime('2024-02-29T10:15:30+02:00') + duration({days: -739000})) AS c",
            "0000-11-06T10:15:30+02:00",
        ),
        (
            "RETURN toString(duration.inSeconds(date('0001-01-01'), date('1970-01-01'))) AS c",
            "PT17259888H",
        ),
        (
            "RETURN toString(date('2024-02-29') + duration({seconds: -63800000000})) AS c",
            "0002-06-04",
        ),
        (
            "RETURN toString(localtime('10:15:30') + duration({seconds: -63800000000})) AS c",
            "12:02:10",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

/// The datetime range still bounds the result: a seconds total reaches
/// the same edge a day total does, and one second past either edge — or
/// the widest seconds field — is the range error.
#[test]
fn seconds_past_the_datetime_range_still_reject() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(datetime('2024-02-29T10:15:30Z') + duration({seconds: 8208557675069})) AS c",
            "+262142-12-31T23:59:59Z",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15:30Z') + duration({seconds: -8336310430530})) AS c",
            "-262143-01-01T00:00:00Z",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
    for query in [
        "RETURN datetime('2024-02-29T10:15:30Z') + duration({seconds: 8208557675070}) AS c",
        "RETURN datetime('2024-02-29T10:15:30Z') + duration({seconds: -8336310430531}) AS c",
        "RETURN datetime('2024-02-29T10:15:30Z') + duration({seconds: 9223372036854775807}) AS c",
        "RETURN datetime('2024-02-29T10:15:30Z') + duration({days: 95006455}) AS c",
    ] {
        let err = err_text(c.query(query));
        assert_eq!(err, "type error: temporal value out of range", "{query}");
    }
}
