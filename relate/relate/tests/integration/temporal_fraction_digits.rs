//! The seconds fraction's digit budget in the time-bearing string forms,
//! as the reference engine reads it: a fraction wider than nine digits —
//! the nanosecond resolution's decimal width, the documented maximum —
//! is the reference engine's per-type parse rejection, never a silently
//! truncated nanosecond value (`localdatetime('2024-02-29T10:15:30.
//! 1234567891')` answered `2024-02-29T10:15:30.123456789`). Every
//! time-bearing string kind answers it with its own type's name; the
//! nine-digit-or-fewer fractions keep parsing, and the rejections the
//! budget must not disturb keep their own texts.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, text};

/// The reported shapes plus the neighborhood: every time-bearing string
/// kind, the zone-suffix and bracket spellings, the far-year civil body,
/// the compact time, the decimal comma, and the digit-count rule (a
/// trailing-zero tenth digit rejects like any wider spelling).
#[test]
fn over_wide_seconds_fractions_error_per_kind() {
    let mut c = connection();
    for (query, ty) in [
        (
            "RETURN localdatetime('2024-02-29T10:15:30.1234567891') AS c",
            "LocalDateTime",
        ),
        (
            "RETURN datetime('2024-02-29T10:15:30.1234567891') AS c",
            "DateTime",
        ),
        (
            "RETURN datetime('2024-02-29T10:15:30.1234567891Z') AS c",
            "DateTime",
        ),
        (
            "RETURN datetime('2024-02-29T10:15:30.1234567891+05:30') AS c",
            "DateTime",
        ),
        (
            "RETURN datetime('2024-02-29T10:15:30.1234567891[Asia/Tokyo]') AS c",
            "DateTime",
        ),
        (
            "RETURN datetime('+275760-09-13T10:15:30.1234567891Z') AS c",
            "DateTime",
        ),
        (
            "RETURN localdatetime('2024-02-29T10:15:30,1234567891') AS c",
            "LocalDateTime",
        ),
        ("RETURN time('10:15:30.1234567891') AS c", "Time"),
        ("RETURN time('10:15:30.1234567891-05:00') AS c", "Time"),
        ("RETURN time('101530.1234567891') AS c", "Time"),
        ("RETURN localtime('10:15:30.1234567891') AS c", "LocalTime"),
        ("RETURN localtime('10:15:30.1234567890') AS c", "LocalTime"),
    ] {
        let err = err_text(c.query(query));
        assert_eq!(
            err,
            format!("syntax error: Text cannot be parsed to a {ty}"),
            "{query}: {err}"
        );
    }
}

/// The controls: the exactly-nine fraction and the shorter ones keep
/// parsing on every kind, and the rejections the budget must not
/// disturb keep their own texts — a leap second its component message,
/// a body the decode never accepted its whole-literal one.
#[test]
fn nine_digit_fractions_and_neighbor_rejections_keep_their_behavior() {
    let mut c = connection();
    for (query, expected) in [
        (
            "RETURN toString(localdatetime('2024-02-29T10:15:30.123456789')) AS c",
            "2024-02-29T10:15:30.123456789",
        ),
        (
            "RETURN toString(datetime('2024-02-29T10:15:30.123456789Z')) AS c",
            "2024-02-29T10:15:30.123456789Z",
        ),
        (
            "RETURN toString(time('10:15:30.123456789')) AS c",
            "10:15:30.123456789Z",
        ),
        (
            "RETURN toString(localtime('10:15:30.123456789')) AS c",
            "10:15:30.123456789",
        ),
        (
            "RETURN toString(localdatetime('2024-02-29T10:15:30,1234')) AS c",
            "2024-02-29T10:15:30.1234",
        ),
        ("RETURN toString(time('101530.5')) AS c", "10:15:30.5Z"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
    for (query, fragment) in [
        (
            "RETURN localdatetime('2024-02-29T10:15:60.1234567891') AS c",
            "Invalid value for SecondOfMinute (valid values 0 - 59): 60",
        ),
        (
            "RETURN localdatetime('2024-02-99T10:15:30.1234567891') AS c",
            "Text cannot be parsed to a LocalDateTime",
        ),
    ] {
        let err = err_text(c.query(query));
        assert!(err.contains(fragment), "{query}: {err}");
    }
}
