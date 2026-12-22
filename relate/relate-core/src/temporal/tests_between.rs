//! Temporal `duration.between` tests: the pair-domain classification and the
//! per-unit shaping, beside the functions they cover (the additive/scaling
//! family stays in `tests_arith.rs`, the zoned-pair suite in
//! `tests_between_zoned.rs`, the cross-module temporal behavior in
//! `tests.rs`, and the out-of-range sweep in `tests_ranges.rs`).

use super::*;
use crate::temporal::parse_iso;

use super::test_support::assert_between_table;

/// A `Temporal::Time` (offset-carrying time of day at UTC) fixture: the
/// time-only domain's shared operand shape.
fn time_of_day(hour: u32, minute: u32) -> Temporal {
    Temporal::Time {
        time: NaiveTime::from_hms_opt(hour, minute, 0).unwrap(),
        offset: 0,
    }
}

/// The time-of-day domain has no months or days between operands, but a
/// readable date-like operand still yields the pinned all-zero triple through
/// `shaped_duration` (the guard that used to short-circuit this was removed
/// with its `mixed` flag).
#[test]
fn time_against_date_shapes_zero_months_and_days() {
    let time = time_of_day(12, 0);
    let date = Temporal::Date(NaiveDate::from_ymd_opt(2020, 1, 1).unwrap());
    assert_eq!(
        duration_between_unit(&time, &date, BetweenUnit::Months)
            .unwrap()
            .iso_string(),
        "PT0S"
    );
    assert_eq!(
        duration_between_unit(&time, &date, BetweenUnit::Days)
            .unwrap()
            .iso_string(),
        "PT0S"
    );
    assert_eq!(
        duration_between_unit(&date, &time, BetweenUnit::Full)
            .unwrap()
            .iso_string(),
        "PT12H"
    );
}

/// An unreadable operand in the time-of-day domain is the same typed
/// `duration.between` error for every unit: the deleted `mixed` guard used to
/// return a zero duration for months/days while full/seconds already errored.
#[test]
fn time_domain_unreadable_operand_errors_for_every_unit() {
    let time = time_of_day(12, 0);
    let duration = Temporal::Duration {
        months: 0,
        days: 0,
        nanos: 1,
    };
    for unit in [
        BetweenUnit::Full,
        BetweenUnit::Months,
        BetweenUnit::Days,
        BetweenUnit::Seconds,
    ] {
        assert_eq!(
            duration_between_unit(&time, &duration, unit),
            Err(Error::ty("duration.between"))
        );
    }
}

/// A context datetime whose wall clock leaves chrono's range has no reading
/// in the zone domain: the missing date propagates as the typed
/// `duration.between` error instead of anchoring the time of day to a
/// fabricated 1970-01-01.
#[test]
fn time_of_day_with_unreadable_context_errors() {
    let ctx = Temporal::DateTime {
        utc: NaiveDate::MAX.and_time(NaiveTime::MIN),
        // One day past chrono's maximum date.
        offset: 86_400,
        zone: Some("Europe/Stockholm".into()),
    };
    let local = Temporal::LocalTime(NaiveTime::from_hms_opt(12, 0, 0).unwrap());
    let zoned = time_of_day(12, 0);
    assert_eq!(
        duration_between(&local, &ctx),
        Err(Error::ty("duration.between"))
    );
    assert_eq!(
        duration_between(&zoned, &ctx),
        Err(Error::ty("duration.between"))
    );
}

/// The month-end rows: a month counts only once the end day of month has
/// covered the start's, so an end on the last day of a month shorter than
/// the start day is days, never the clamped month the overshoot probe
/// counted. Expected values follow the reference engine's date-pair
/// decomposition — java.time's `monthsUntil` month count plus the clamped
/// month step and epoch-day remainder its `duration.between` hands date
/// pairs to; the `2024-01-31/-30 → 2024-02-29` rows are live-pinned
/// against it (`P29D`, `PT0S`).
#[test]
fn month_end_rows_count_days_not_a_clamped_month() {
    let date = |iso: &str| parse_iso("date", iso).unwrap();
    assert_between_table(&[
        (
            date("2024-01-31"),
            date("2024-02-29"),
            BetweenUnit::Full,
            "P29D",
        ),
        (
            date("2024-01-30"),
            date("2024-02-29"),
            BetweenUnit::Months,
            "PT0S",
        ),
        (
            date("2024-01-30"),
            date("2024-02-29"),
            BetweenUnit::Full,
            "P30D",
        ),
        (
            date("2011-01-31"),
            date("2011-02-28"),
            BetweenUnit::Full,
            "P28D",
        ),
        (
            date("2011-01-30"),
            date("2011-02-28"),
            BetweenUnit::Full,
            "P29D",
        ),
        (
            date("2024-01-31"),
            date("2024-04-30"),
            BetweenUnit::Full,
            "P2M30D",
        ),
        (
            date("2024-10-31"),
            date("2024-11-30"),
            BetweenUnit::Full,
            "P30D",
        ),
        (
            date("2024-08-31"),
            date("2024-09-30"),
            BetweenUnit::Full,
            "P30D",
        ),
        (
            date("2024-05-31"),
            date("2024-06-30"),
            BetweenUnit::Full,
            "P30D",
        ),
        (
            date("2024-02-29"),
            date("2025-02-28"),
            BetweenUnit::Full,
            "P11M30D",
        ),
    ]);
}

/// The covered-day controls: a start day the (crossing-adjusted) end day
/// covers still counts its month, forward and backward — every row here
/// already agreed before the fix and must stay put. The truncated packed
/// division keeps the backward direction at one month less, never two.
#[test]
fn covered_day_and_backward_controls_stay_put() {
    let date = |iso: &str| parse_iso("date", iso).unwrap();
    assert_between_table(&[
        (
            date("2024-01-29"),
            date("2024-02-29"),
            BetweenUnit::Full,
            "P1M",
        ),
        (
            date("2024-01-29"),
            date("2024-02-29"),
            BetweenUnit::Months,
            "P1M",
        ),
        (
            date("2024-01-25"),
            date("2024-02-10"),
            BetweenUnit::Full,
            "P16D",
        ),
        (
            date("2024-01-31"),
            date("2024-02-20"),
            BetweenUnit::Full,
            "P20D",
        ),
        (
            date("2024-01-31"),
            date("2024-03-30"),
            BetweenUnit::Full,
            "P1M30D",
        ),
        (
            date("2024-01-31"),
            date("2024-03-31"),
            BetweenUnit::Full,
            "P2M",
        ),
        (
            date("2024-01-31"),
            date("2025-01-31"),
            BetweenUnit::Full,
            "P1Y",
        ),
        (
            date("2024-11-30"),
            date("2024-12-31"),
            BetweenUnit::Full,
            "P1M1D",
        ),
        (
            date("2024-12-31"),
            date("2025-01-31"),
            BetweenUnit::Full,
            "P1M",
        ),
        (
            date("2024-04-30"),
            date("2024-05-31"),
            BetweenUnit::Full,
            "P1M1D",
        ),
        (
            date("2023-02-28"),
            date("2024-02-29"),
            BetweenUnit::Full,
            "P1Y1D",
        ),
        (
            date("2024-03-31"),
            date("2024-02-29"),
            BetweenUnit::Full,
            "P-1M",
        ),
        (
            date("2025-01-31"),
            date("2024-12-31"),
            BetweenUnit::Full,
            "P-1M",
        ),
        (
            date("2024-02-29"),
            date("2024-03-31"),
            BetweenUnit::Full,
            "P1M2D",
        ),
        (
            date("2024-04-30"),
            date("2024-01-31"),
            BetweenUnit::Full,
            "P-2M-29D",
        ),
        (
            date("2024-03-01"),
            date("2024-01-31"),
            BetweenUnit::Full,
            "P-1M-1D",
        ),
        (
            date("2024-02-05"),
            date("2024-01-31"),
            BetweenUnit::Full,
            "P-5D",
        ),
        (
            date("2024-06-20"),
            date("2024-06-15"),
            BetweenUnit::Full,
            "P-5D",
        ),
    ]);
}

/// The datetime rows: equal times of day decompose like the dates, a
/// time-of-day crossing moves the month count's end date to the crossing
/// day (java.time's `LocalDateTime.until` adjustment), and `inDays`
/// counts the whole days covered in the direction of travel.
#[test]
fn datetime_rows_read_the_crossing_day() {
    let local = |iso: &str| parse_iso("localdatetime", iso).unwrap();
    assert_between_table(&[
        (
            local("2024-01-31T00:00"),
            local("2024-02-29T00:00"),
            BetweenUnit::Full,
            "P29D",
        ),
        (
            local("2024-01-30T00:00"),
            local("2024-02-29T00:00"),
            BetweenUnit::Months,
            "PT0S",
        ),
        (
            local("2024-01-31T12:00"),
            local("2024-02-29T06:00"),
            BetweenUnit::Full,
            "P28DT18H",
        ),
        // A crossing at a month boundary: the crossing day has not
        // covered the start day, so no month counts — days only.
        (
            local("2024-01-15T12:00"),
            local("2024-02-15T06:00"),
            BetweenUnit::Full,
            "P30DT18H",
        ),
        (
            local("2024-02-15T06:00"),
            local("2024-01-15T12:00"),
            BetweenUnit::Full,
            "P-30DT-18H",
        ),
        (
            local("2024-01-29T12:00"),
            local("2024-02-29T06:00"),
            BetweenUnit::Full,
            "P30DT18H",
        ),
        (
            local("2024-01-29T12:00"),
            local("2024-02-29T06:00"),
            BetweenUnit::Months,
            "PT0S",
        ),
        // A crossing that moves the end date onto a month end.
        (
            local("2024-01-31T12:00"),
            local("2024-03-01T06:00"),
            BetweenUnit::Full,
            "P29DT18H",
        ),
        // No crossing: the end time of day covers the start's.
        (
            local("2024-01-15T06:00"),
            local("2024-02-15T12:00"),
            BetweenUnit::Full,
            "P1MT6H",
        ),
        (
            local("2024-01-04T12:00"),
            local("2024-01-05T06:00"),
            BetweenUnit::Days,
            "PT0S",
        ),
        (
            local("2024-01-04T06:00"),
            local("2024-01-05T12:00"),
            BetweenUnit::Days,
            "P1D",
        ),
    ]);
}

/// The civil rows: unbounded far years and TCK-range ±999999999
/// datetimes answer exactly what the chrono range answers for the same
/// calendar positions (the raw day-of-month difference used to shape
/// these as `P1M-2D` and `P1M-15D`).
#[test]
fn civil_rows_match_the_chrono_range() {
    let far = 9_000_000_000_000_000_000;
    let civil = |month: u32, day: u32| Temporal::CivilDate {
        year: far,
        month,
        day,
    };
    let civil_dt = |month: u32, day: u32, time: NaiveTime| Temporal::CivilDateTime {
        year: 999_999_999,
        month,
        day,
        time,
    };
    let noon = NaiveTime::from_hms_opt(12, 0, 0).unwrap();
    let six = NaiveTime::from_hms_opt(6, 0, 0).unwrap();
    assert_between_table(&[
        (civil(1, 31), civil(2, 29), BetweenUnit::Full, "P29D"),
        (civil(1, 30), civil(2, 29), BetweenUnit::Months, "PT0S"),
        (civil(1, 25), civil(2, 10), BetweenUnit::Full, "P16D"),
        (
            civil_dt(1, 4, noon),
            civil_dt(1, 5, six),
            BetweenUnit::Days,
            "PT0S",
        ),
        (
            civil_dt(1, 31, NaiveTime::MIN),
            civil_dt(2, 29, NaiveTime::MIN),
            BetweenUnit::Full,
            "P29D",
        ),
        (
            civil_dt(1, 5, noon),
            civil_dt(2, 10, six),
            BetweenUnit::Full,
            "P1M4DT18H",
        ),
    ]);
}

/// An offset time against a datetime borrows the datetime's wall date at
/// its own offset and compares instants (the reference engine's rule: a
/// missing date takes the other argument's): `10:00Z` against
/// `1999-12-31T23:59:59-05:00` is `PT18H59M59S`, where the time-of-day
/// reading answered `PT-5H-1S`. The span stays all nanoseconds — the time
/// side has no date to decompose — and the reverse direction negates it.
#[test]
fn offset_time_against_datetime_borrows_its_date() {
    let t = |s: &str| parse_iso("time", s).unwrap();
    let dt = |s: &str| parse_iso("datetime", s).unwrap();
    let lt = |s: &str| parse_iso("localtime", s).unwrap();
    let minus5 = dt("1999-12-31T23:59:59-05:00");
    let new_york = dt("1999-12-31T23:59:59[America/New_York]");
    use BetweenUnit::*;
    assert_between_table(&[
        // The repro shapes, both directions.
        (t("10:00Z"), minus5.clone(), Full, "PT18H59M59S"),
        (t("10:00Z"), minus5.clone(), Seconds, "PT18H59M59S"),
        (minus5.clone(), t("10:00Z"), Full, "PT-18H-59M-59S"),
        (minus5.clone(), t("10:00Z"), Seconds, "PT-18H-59M-59S"),
        // An offset shift crossing midnight: whole hours, never `P1D…`;
        // `inDays` counts the covered day, `inMonths` none.
        (t("02:00Z"), minus5.clone(), Full, "PT26H59M59S"),
        (t("02:00Z"), minus5.clone(), Days, "P1D"),
        (t("02:00Z"), minus5.clone(), Months, "PT0S"),
        (minus5.clone(), t("02:00Z"), Days, "P-1D"),
        (t("10:00Z"), minus5.clone(), Days, "PT0S"),
        (t("10:00Z"), minus5.clone(), Months, "PT0S"),
        // Same-zone pairs read like their times of day.
        (t("10:00Z"), dt("1999-12-31T23:59:59Z"), Full, "PT13H59M59S"),
        (t("10:00-05:00"), minus5.clone(), Full, "PT13H59M59S"),
        // A named-zone datetime: the time keeps its own offset.
        (t("10:00Z"), new_york.clone(), Full, "PT18H59M59S"),
        (t("02:00Z"), new_york.clone(), Full, "PT26H59M59S"),
        (new_york.clone(), t("02:00Z"), Seconds, "PT-26H-59M-59S"),
        // Unchanged controls: a local time reads the datetime's wall clock,
        // and two offset times compare at UTC.
        (
            lt("10:00"),
            dt("1999-12-31T23:59:59Z"),
            Seconds,
            "PT13H59M59S",
        ),
        (lt("10:00"), minus5.clone(), Full, "PT13H59M59S"),
        (lt("10:00"), new_york, Full, "PT13H59M59S"),
        (t("10:00+02:00"), t("09:00Z"), Full, "PT1H"),
        // A date reads as midnight against a time.
        (
            parse_iso("date", "1999-12-31").unwrap(),
            t("10:00Z"),
            Full,
            "PT10H",
        ),
    ]);
}
