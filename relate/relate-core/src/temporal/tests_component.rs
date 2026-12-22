//! The component-accessor tests: the one exposure table per kind, the
//! zero-offset spelling, the far-year civil readings, and the duration
//! accessor conventions — truncated aggregates and `…Of…` remainders,
//! the floored sub-second split.

use chrono::NaiveDate;

use crate::Value;

use super::clock::ClockKind;
use super::component::{duration_accessor_names, read};
use super::test_support::duration;
use super::Temporal;

fn sample(kind: ClockKind) -> Temporal {
    super::construct::construct(kind, None).expect("a default sample constructs")
}

/// The readers are the one exposure table: each kind answers exactly the
/// components it carries and rejects the rest with the typed `no such
/// component` text — pinned by example, because the readers themselves
/// now are the policy.
#[test]
fn accessors_read_exactly_the_parts_the_kind_carries() {
    let date = sample(ClockKind::Date);
    assert!(read(&date, "year").is_ok());
    assert!(read(&date, "dayOfQuarter").is_ok());
    assert!(read(&date, "epochSeconds").is_err());
    assert!(read(&date, "hour").is_err());
    assert!(read(&date, "offset").is_err());

    let localtime = sample(ClockKind::LocalTime);
    assert!(read(&localtime, "hour").is_ok());
    assert!(read(&localtime, "timezone").is_err());
    assert!(read(&localtime, "year").is_err());

    let time = sample(ClockKind::Time);
    assert!(read(&time, "hour").is_ok());
    assert!(read(&time, "offsetMinutes").is_ok());
    assert!(read(&time, "timezone").is_ok());
    assert!(read(&time, "year").is_err());
    assert!(read(&time, "epochMillis").is_err());

    let localdatetime = sample(ClockKind::LocalDateTime);
    assert!(read(&localdatetime, "year").is_ok());
    assert!(read(&localdatetime, "hour").is_ok());
    assert!(read(&localdatetime, "timezone").is_err());
    assert!(read(&localdatetime, "epochSeconds").is_err());

    let datetime = sample(ClockKind::DateTime);
    assert!(read(&datetime, "year").is_ok());
    assert!(read(&datetime, "timezone").is_ok());
    assert!(read(&datetime, "epochMillis").is_ok());

    let err = read(&date, "hour").unwrap_err();
    assert!(err.to_string().contains("no such component"), "{err}");
}

/// B8: one zero-offset rule — a stored zero offset renders `Z` through
/// both the `timezone` and the `offset` accessor, the same spelling the
/// ISO suffix uses, while a non-zero offset keeps its numeric form.
#[test]
fn a_zero_offset_renders_z_through_both_accessors() {
    for (spelling, zone) in [("12:00Z", "Z"), ("12:00+01:00", "+01:00")] {
        let t = crate::temporal::parse_iso("time", spelling).unwrap();
        for accessor in ["timezone", "offset"] {
            assert_eq!(
                read(&t, accessor).unwrap(),
                Value::String(zone.into()),
                "{spelling} .{accessor}"
            );
        }
    }
}

/// B7: a stored offset that pushes the wall clock past chrono's range is
/// the typed range failure of the part reader — not an internal "no
/// reader" error far from the cause.
#[test]
fn an_out_of_range_offset_is_a_typed_range_error() {
    let t = Temporal::DateTime {
        utc: NaiveDate::MAX.and_hms_opt(23, 59, 59).unwrap(),
        offset: 3600,
        zone: None,
    };
    let err = read(&t, "year").unwrap_err();
    assert!(err.to_string().contains("out of range"), "{err}");
}

/// A far-year `Date` reads the calendar accessors of its kind (live
/// Neo4j values at both edges); a part the kind lacks stays rejected.
#[test]
fn a_far_year_date_reads_the_calendar_accessors() {
    let date = crate::temporal::parse_iso("date", "-999999999-01-01").unwrap();
    assert!(matches!(date, Temporal::CivilDate { .. }));
    assert_eq!(read(&date, "year").unwrap(), Value::Int(-999_999_999));
    assert_eq!(read(&date, "month").unwrap(), Value::Int(1));
    assert_eq!(read(&date, "day").unwrap(), Value::Int(1));
    assert_eq!(read(&date, "quarter").unwrap(), Value::Int(1));
    // Live Neo4j: week 1 of week-year -999999999, a Monday, ordinal 1.
    assert_eq!(read(&date, "week").unwrap(), Value::Int(1));
    assert_eq!(read(&date, "weekYear").unwrap(), Value::Int(-999_999_999));
    assert_eq!(read(&date, "dayOfWeek").unwrap(), Value::Int(1));
    assert_eq!(read(&date, "ordinalDay").unwrap(), Value::Int(1));
    assert_eq!(read(&date, "dayOfQuarter").unwrap(), Value::Int(1));
    // Live Neo4j: +999999999-01-01 is a Friday in week 53 of 999999998.
    let top = crate::temporal::parse_iso("date", "+999999999-01-01").unwrap();
    assert_eq!(read(&top, "week").unwrap(), Value::Int(53));
    assert_eq!(read(&top, "weekYear").unwrap(), Value::Int(999_999_998));
    assert_eq!(read(&top, "dayOfWeek").unwrap(), Value::Int(5));
    let err = read(&date, "hour").unwrap_err();
    assert!(err.to_string().contains("no such component"), "{err}");
}

/// A far-year `LocalDateTime` reads the calendar and clock halves and
/// rejects the zone parts it lacks.
#[test]
fn a_far_year_localdatetime_reads_calendar_and_clock() {
    let local = crate::temporal::parse_iso("localdatetime", "+999999999-12-31T23:59:58.5").unwrap();
    assert!(matches!(local, Temporal::CivilDateTime { .. }));
    assert_eq!(read(&local, "year").unwrap(), Value::Int(999_999_999));
    assert_eq!(read(&local, "month").unwrap(), Value::Int(12));
    assert_eq!(read(&local, "second").unwrap(), Value::Int(58));
    assert_eq!(read(&local, "millisecond").unwrap(), Value::Int(500));
    assert!(read(&local, "offset").is_err());
}

/// A far-year `DateTime` reads calendar, clock and zone parts; the epoch
/// units derive from epoch millis, so both fail past i64 and both read
/// exactly within it (live: year 285200616 reads, year 500000000 fails).
#[test]
fn a_far_year_datetime_reads_zone_parts_and_bounded_epochs() {
    let zoned = crate::temporal::parse_iso("datetime", "+999999999-12-31T23:59:58+01:00").unwrap();
    assert!(matches!(zoned, Temporal::CivilZoned(_)));
    assert_eq!(read(&zoned, "day").unwrap(), Value::Int(31));
    assert_eq!(read(&zoned, "hour").unwrap(), Value::Int(23));
    assert_eq!(read(&zoned, "offsetMinutes").unwrap(), Value::Int(60));
    assert_eq!(
        read(&zoned, "offset").unwrap(),
        Value::String("+01:00".into())
    );
    assert_eq!(read(&zoned, "week").unwrap(), Value::Int(52));
    assert_eq!(read(&zoned, "ordinalDay").unwrap(), Value::Int(365));
    // Both epoch units derive from epoch millis: the far-year value fails
    // both past i64, and both read exactly within it (live: year 285200616
    // reads, year 500000000 fails).
    let edge = crate::temporal::parse_iso("datetime", "+285200616-06-01T00:00Z").unwrap();
    assert!(matches!(edge, Temporal::CivilZoned(_)));
    for (unit, expected) in [
        ("epochSeconds", 8_999_999_995_363_200),
        ("epochMillis", 8_999_999_995_363_200_000),
    ] {
        let err = read(&zoned, unit).unwrap_err();
        assert!(err.to_string().contains("out of range"), "{unit}: {err}");
        assert_eq!(read(&edge, unit).unwrap(), Value::Int(expected), "{unit}");
    }
}

/// The duration vocabulary is its own table: the singular calendar names
/// are not duration components, the plural aggregate names are.
#[test]
fn duration_reads_only_its_own_spellings() {
    let d = duration("P1Y2M3D");
    assert_eq!(read(&d, "years").unwrap(), Value::Int(1));
    assert_eq!(read(&d, "months").unwrap(), Value::Int(14));
    assert!(read(&d, "year").is_err());
    assert!(read(&d, "weekOfMonth").is_err());
    assert!(read(&d, "epochSeconds").is_err());
}

/// A negative duration's calendar `…Of…` remainders truncate with the
/// sign of the stored months/days — the reference engine's convention
/// and the clock accessors' — never a positive modulo (`P-10M` used to
/// read monthsOfYear 2).
#[test]
fn negative_calendar_components_read_the_truncated_remainder() {
    let ten = duration("P-10M");
    assert_eq!(read(&ten, "months").unwrap(), Value::Int(-10));
    assert_eq!(read(&ten, "years").unwrap(), Value::Int(0));
    assert_eq!(read(&ten, "quarters").unwrap(), Value::Int(-3));
    assert_eq!(read(&ten, "monthsOfYear").unwrap(), Value::Int(-10));
    assert_eq!(read(&ten, "monthsOfQuarter").unwrap(), Value::Int(-1));
    assert_eq!(read(&ten, "quartersOfYear").unwrap(), Value::Int(-3));

    let five = duration("-P5M");
    assert_eq!(read(&five, "monthsOfYear").unwrap(), Value::Int(-5));
    assert_eq!(read(&five, "monthsOfQuarter").unwrap(), Value::Int(-2));
    assert_eq!(read(&five, "quartersOfYear").unwrap(), Value::Int(-1));

    // A magnitude past the year keeps truncating: -14 months is -1
    // year, -2 months-of-year, 0 quarters-of-year.
    let fourteen = duration("-P14M");
    assert_eq!(read(&fourteen, "years").unwrap(), Value::Int(-1));
    assert_eq!(read(&fourteen, "quarters").unwrap(), Value::Int(-4));
    assert_eq!(read(&fourteen, "monthsOfYear").unwrap(), Value::Int(-2));
    assert_eq!(read(&fourteen, "monthsOfQuarter").unwrap(), Value::Int(-2));
    assert_eq!(read(&fourteen, "quartersOfYear").unwrap(), Value::Int(0));

    let twenty = duration("-P20D");
    assert_eq!(read(&twenty, "days").unwrap(), Value::Int(-20));
    assert_eq!(read(&twenty, "weeks").unwrap(), Value::Int(-2));
    assert_eq!(read(&twenty, "daysOfWeek").unwrap(), Value::Int(-6));
}

/// The clock accessors of a negative duration carry the same truncated
/// convention (the controls the calendar fix aligns with): whole-unit
/// aggregates and `…Of…` remainders both take the sign of the stored
/// nanoseconds.
#[test]
fn negative_clock_components_read_the_truncated_remainder() {
    let minutes = duration("-PT90M");
    assert_eq!(read(&minutes, "hours").unwrap(), Value::Int(-1));
    assert_eq!(read(&minutes, "minutes").unwrap(), Value::Int(-90));
    assert_eq!(read(&minutes, "minutesOfHour").unwrap(), Value::Int(-30));
    assert_eq!(read(&minutes, "seconds").unwrap(), Value::Int(-5400));
    assert_eq!(read(&minutes, "secondsOfMinute").unwrap(), Value::Int(0));

    let seconds = duration("-PT90S");
    assert_eq!(read(&seconds, "minutes").unwrap(), Value::Int(-1));
    assert_eq!(read(&seconds, "minutesOfHour").unwrap(), Value::Int(-1));
    assert_eq!(read(&seconds, "secondsOfMinute").unwrap(), Value::Int(-30));
}

/// A negative sub-second duration reads the one floored split
/// (`split_seconds`, the reference engine's own stored model): a
/// negative whole-second count beside a non-negative sub-second
/// remainder, so the fraction accessors never answer a negative
/// remainder of a floored second.
#[test]
fn a_negative_sub_second_duration_reads_the_floored_split() {
    let d = duration("-PT1.5S");
    assert_eq!(read(&d, "seconds").unwrap(), Value::Int(-2));
    assert_eq!(read(&d, "secondsOfMinute").unwrap(), Value::Int(-2));
    assert_eq!(read(&d, "milliseconds").unwrap(), Value::Int(-1500));
    assert_eq!(read(&d, "millisecondsOfSecond").unwrap(), Value::Int(500));
    assert_eq!(read(&d, "microseconds").unwrap(), Value::Int(-1_500_000));
    assert_eq!(
        read(&d, "microsecondsOfSecond").unwrap(),
        Value::Int(500_000)
    );
    assert_eq!(read(&d, "nanoseconds").unwrap(), Value::Int(-1_500_000_000));
    assert_eq!(
        read(&d, "nanosecondsOfSecond").unwrap(),
        Value::Int(500_000_000)
    );
}

/// One negative shape across every accessor the vocabulary admits, every
/// stored lane negative — months, days and nanoseconds — so the one
/// convention is proven across the calendar and clock lanes together:
/// truncated calendar remainders, truncated clock aggregates, floored
/// sub-second split. The walk is driven by the reader's own name table,
/// so a spelling the table gains without an expected value here (or a
/// stale one) fails, not just the count.
#[test]
fn a_negative_duration_reads_every_accessor_by_one_convention() {
    let d = duration("-P14M1DT2H3M4.5S");
    // The expected values keyed by the reader's own lower-case spellings,
    // so the comparison against the table's names is exact.
    let expected: &[(&str, i64)] = &[
        ("years", -1),
        ("quarters", -4),
        ("months", -14),
        ("monthsofyear", -2),
        ("monthsofquarter", -2),
        ("quartersofyear", 0),
        ("weeks", 0),
        ("days", -1),
        ("daysofweek", -1),
        ("hours", -2),
        ("minutes", -123),
        ("minutesofhour", -3),
        ("seconds", -7385),
        ("secondsofminute", -5),
        ("milliseconds", -7_384_500),
        ("millisecondsofsecond", 500),
        ("microseconds", -7_384_500_000),
        ("microsecondsofsecond", 500_000),
        ("nanoseconds", -7_384_500_000_000),
        ("nanosecondsofsecond", 500_000_000),
    ];
    let names: Vec<&str> = duration_accessor_names().collect();
    for name in names.iter().copied() {
        let value = super::lookup(expected, name)
            .unwrap_or_else(|| panic!("no expected value for the table's spelling {name}"));
        assert_eq!(read(&d, name).unwrap(), Value::Int(value), "{name}");
    }
    // The walk covered the table exactly: no expected value is stale.
    assert_eq!(expected.len(), names.len());
}

/// The stored model allows mixed-sign components (the ISO grammar's
/// per-numeral sign), and each accessor reads its own component as
/// stored: `P1DT-2H` is one day beside two negative hours.
#[test]
fn a_mixed_sign_duration_reads_each_component_as_stored() {
    let d = duration("P1DT-2H");
    assert_eq!(read(&d, "days").unwrap(), Value::Int(1));
    assert_eq!(read(&d, "daysOfWeek").unwrap(), Value::Int(1));
    assert_eq!(read(&d, "hours").unwrap(), Value::Int(-2));
    assert_eq!(read(&d, "minutes").unwrap(), Value::Int(-120));
    assert_eq!(read(&d, "minutesOfHour").unwrap(), Value::Int(0));
    assert_eq!(read(&d, "seconds").unwrap(), Value::Int(-7200));
    assert_eq!(read(&d, "secondsOfMinute").unwrap(), Value::Int(0));
}
