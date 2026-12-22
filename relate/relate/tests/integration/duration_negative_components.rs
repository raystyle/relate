//! The `…Of…` component accessors of a negative duration read the
//! truncated remainder of the stored component, matching the reference
//! engine's accessor arithmetic: `duration('P-10M').monthsOfYear` is -10,
//! not the positive modulo 2 the engine answered before. The clock
//! accessors (`minutesOfHour`, `secondsOfMinute`) already truncated on
//! both engines; the calendar ones now carry the same convention. The
//! three headline values and both controls are live-pinned; the rest
//! follow the reference engine's published duration-field arithmetic
//! exactly.

use crate::common;

use common::fixtures::connection;
use common::rows::column_ints;

/// The calendar `…Of…` remainders — the three headline repros beside the
/// wider magnitudes and their positive twins.
#[test]
fn calendar_remainders_of_negative_durations_truncate() {
    let mut conn = connection();
    for (query, expected) in [
        ("RETURN duration('P-10M').monthsOfYear AS c", -10),
        ("RETURN duration('-P5M').quartersOfYear AS c", -1),
        ("RETURN duration('-P20D').daysOfWeek AS c", -6),
        ("RETURN duration('P-10M').monthsOfQuarter AS c", -1),
        ("RETURN duration('-P5M').monthsOfYear AS c", -5),
        ("RETURN duration('-P5M').monthsOfQuarter AS c", -2),
        // A magnitude past the year keeps truncating: -14 months is -1
        // year, -2 months-of-year, 0 quarters-of-year.
        ("RETURN duration('-P14M').monthsOfYear AS c", -2),
        ("RETURN duration('-P14M').quartersOfYear AS c", 0),
        ("RETURN duration('-P14M').years AS c", -1),
        ("RETURN duration('-P20D').weeks AS c", -2),
        ("RETURN duration('-P20D').days AS c", -20),
        // Positive durations read the same arithmetic, unchanged.
        ("RETURN duration('P10M').monthsOfYear AS c", 10),
        ("RETURN duration('P10M').quartersOfYear AS c", 3),
        ("RETURN duration('P10M').monthsOfQuarter AS c", 1),
        ("RETURN duration('P20D').daysOfWeek AS c", 6),
    ] {
        assert_eq!(column_ints(&mut conn, query), vec![expected], "{query}");
    }
}

/// The clock accessors — the two controls that already truncate on both
/// engines, their aggregates, and the sub-second split of a negative
/// fraction (the stored model both engines share: floored whole seconds
/// beside a non-negative remainder).
#[test]
fn clock_accessors_of_negative_durations_truncate() {
    let mut conn = connection();
    for (query, expected) in [
        ("RETURN duration('-PT90M').minutesOfHour AS c", -30),
        ("RETURN duration('-PT90S').secondsOfMinute AS c", -30),
        ("RETURN duration('-PT90M').hours AS c", -1),
        ("RETURN duration('-PT90M').minutes AS c", -90),
        ("RETURN duration('-PT90M').seconds AS c", -5400),
        ("RETURN duration('-PT90S').minutes AS c", -1),
        ("RETURN duration('-PT90S').minutesOfHour AS c", -1),
        ("RETURN duration('-PT1.5S').seconds AS c", -2),
        ("RETURN duration('-PT1.5S').secondsOfMinute AS c", -2),
        ("RETURN duration('-PT1.5S').milliseconds AS c", -1500),
        ("RETURN duration('-PT1.5S').millisecondsOfSecond AS c", 500),
        (
            "RETURN duration('-PT1.5S').nanosecondsOfSecond AS c",
            500_000_000,
        ),
    ] {
        assert_eq!(column_ints(&mut conn, query), vec![expected], "{query}");
    }
}

/// Mixed-sign components (the grammar's per-numeral sign) read as
/// stored: one day beside two negative hours.
#[test]
fn mixed_sign_components_read_as_stored() {
    let mut conn = connection();
    for (query, expected) in [
        ("RETURN duration('P1DT-2H').days AS c", 1),
        ("RETURN duration('P1DT-2H').daysOfWeek AS c", 1),
        ("RETURN duration('P1DT-2H').hours AS c", -2),
        ("RETURN duration('P1DT-2H').minutesOfHour AS c", 0),
    ] {
        assert_eq!(column_ints(&mut conn, query), vec![expected], "{query}");
    }
}
