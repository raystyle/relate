use super::test_support::{assert_each_errs_without_unwinding, component_map, naive_utc};
use super::*;

/// A raw `Temporal::Duration` triple — the one local builder of the
/// sweeps below, deliberately bypassing the duration parser: these cases
/// probe arithmetic on stored lane values the parser would refuse.
fn dur(months: i64, days: i64, nanos: i128) -> Temporal {
    Temporal::Duration {
        months,
        days,
        nanos,
    }
}

/// One out-of-range case: a label plus the thunk exercising an arithmetic
/// path that must return `Err`, never unwind. The alias keeps the `Vec`
/// bindings in the family sweeps below readable
/// (clippy::type_complexity); the lifetime parameter lets thunks borrow
/// a sweep's local fixtures.
type OutOfRangeCase<'a> = (
    &'static str,
    Box<dyn FnOnce() -> std::result::Result<Temporal, Error> + 'a>,
);

/// Out-of-range temporal arithmetic must surface as `Err`, never unwind
/// (memdb-merge/03-temporal-parse-safety repair) — the duration add,
/// subtract and scale family of the sweep: the reviewer-reproduced
/// `add_months` unwrap on an out-of-chrono-range year and `ChronoDur`
/// overflow in `add_duration`, plus their sign/variant siblings found in
/// the whole-module re-sweep. Every case here panicked in debug before
/// the repair.
#[test]
fn temporal_arith_out_of_range_errors_not_panics() {
    let date = Temporal::Date(NaiveDate::from_ymd_opt(2024, 1, 1).unwrap());
    let cases: Vec<OutOfRangeCase<'_>> = vec![
        // date + duration({months: 1e12}): add_months out-of-range year, both signs.
        (
            "add_months huge positive",
            Box::new(|| add_duration(&date, &dur(1_000_000_000_000, 0, 0))),
        ),
        (
            "add_months huge negative",
            Box::new(|| add_duration(&date, &dur(-1_000_000_000_000, 0, 0))),
        ),
        (
            "sub_duration negation overflow",
            Box::new(|| sub_duration(&date, &dur(i64::MIN, 0, 0))),
        ),
        // datetime + duration({days: 1e18}): TimeDelta::days out of bounds.
        (
            "add_duration huge days on date",
            Box::new(|| add_duration(&date, &dur(0, i64::MAX / 10, 0))),
        ),
        (
            "add_duration huge days on localdatetime",
            Box::new(|| {
                add_duration(
                    &Temporal::LocalDateTime(
                        NaiveDate::from_ymd_opt(2024, 1, 1)
                            .unwrap()
                            .and_time(NaiveTime::MIN),
                    ),
                    &dur(0, i64::MAX / 10, 0),
                )
            }),
        ),
        (
            "add_duration huge days on datetime",
            Box::new(|| {
                add_duration(
                    &Temporal::DateTime {
                        utc: NaiveDate::from_ymd_opt(2024, 1, 1)
                            .unwrap()
                            .and_time(NaiveTime::MIN),
                        offset: 0,
                        zone: Some("Z".into()),
                    },
                    &dur(0, i64::MAX / 10, 0),
                )
            }),
        ),
        (
            "duration + duration months overflow",
            Box::new(|| add_duration(&dur(i64::MAX, 0, 0), &dur(1, 0, 0))),
        ),
        (
            "duration + duration nanos overflow",
            Box::new(|| add_duration(&dur(0, 0, i128::MAX), &dur(0, 0, 1))),
        ),
        // Repair round 2: the Date arm of add_duration truncated the i128
        // day-equivalent of nanos through `as i64`; beyond-i64 day counts
        // must error honestly instead of wrapping to a small day count.
        (
            "date + duration with beyond-i64 day-equivalent nanos",
            Box::new(|| {
                add_duration(
                    &date,
                    &dur(0, 0, i128::from(i64::MAX) * 86_400_000_000_000 * 2),
                )
            }),
        ),
        (
            "scale duration huge factor",
            Box::new(|| {
                scale_duration(
                    &dur(5, 0, 0),
                    DurationScaling::Multiply,
                    DurationFactor::Float(1e300),
                )
            }),
        ),
    ];
    assert_each_errs_without_unwinding(cases);
}

/// The `duration.between` family of the sweep: the reviewer-reproduced
/// i64 overflow in the civil branch of `duration_between_unit`, for every
/// unit, and the extreme-offset siblings.
#[test]
fn duration_between_out_of_range_errors_not_panics() {
    let civil_far = Temporal::CivilDate {
        year: 9_000_000_000_000_000_000,
        month: 1,
        day: 1,
    };
    let civil_near = Temporal::CivilDate {
        year: -9_000_000_000_000_000_000,
        month: 1,
        day: 1,
    };
    let cases: Vec<OutOfRangeCase<'_>> = vec![
        // duration.between on civil dates with ±9e18 years: i64 overflow in
        // `(yb - ya) * 12`; checked in i128 now, for every unit.
        (
            "duration.between civil huge years",
            Box::new(|| duration_between(&civil_near, &civil_far)),
        ),
        (
            "duration.between civil huge years reversed",
            Box::new(|| duration_between(&civil_far, &civil_near)),
        ),
        (
            "inmonths civil huge years",
            Box::new(|| duration_between_unit(&civil_near, &civil_far, BetweenUnit::Months)),
        ),
        (
            "indays civil huge years",
            Box::new(|| duration_between_unit(&civil_near, &civil_far, BetweenUnit::Days)),
        ),
        (
            "inseconds civil huge years",
            Box::new(|| duration_between_unit(&civil_near, &civil_far, BetweenUnit::Seconds)),
        ),
        // Repair round 2 sweep finds in the negation/cast-of-extreme class.
        (
            "duration.between with i32::MIN time offset",
            Box::new(|| {
                let t = Temporal::Time {
                    time: NaiveTime::from_hms_opt(12, 0, 0).unwrap(),
                    offset: i32::MIN,
                };
                let dt = parse_iso("datetime", "2015-01-01T00:00[Europe/Stockholm]").unwrap();
                duration_between(&t, &dt)
            }),
        ),
        (
            "duration.between with i32::MIN time offset reversed",
            Box::new(|| {
                let t = Temporal::Time {
                    time: NaiveTime::from_hms_opt(12, 0, 0).unwrap(),
                    offset: i32::MIN,
                };
                let dt = parse_iso("datetime", "2015-01-01T00:00[Europe/Stockholm]").unwrap();
                duration_between(&dt, &t)
            }),
        ),
    ];
    assert_each_errs_without_unwinding(cases);
}

/// The truncate family of the sweep: week and weekyear truncation at
/// chrono's lower bound, and the magnitudes the truncation's map extras
/// and civil years carry.
#[test]
fn truncate_out_of_range_errors_not_panics() {
    let date = Temporal::Date(NaiveDate::from_ymd_opt(2024, 1, 1).unwrap());
    let cases: Vec<OutOfRangeCase<'_>> = vec![
        (
            "truncate dayOfWeek huge",
            Box::new(|| {
                truncate(
                    ClockKind::Date,
                    "week",
                    &date,
                    Some(&component_map(&[(
                        "dayOfWeek",
                        Value::Int(9_000_000_000_000_000_000),
                    )])),
                )
            }),
        ),
        // Repair round 2: `NaiveDate - TimeDelta` panics when the Monday of
        // the week falls before NaiveDate::MIN. -262143-01-01 is a Thursday,
        // so Jan 1-4 all underflow; every kind routes through truncate_date.
        (
            "truncate week at chrono min (Thu)",
            Box::new(|| {
                truncate(
                    ClockKind::Date,
                    "week",
                    &Temporal::Date(NaiveDate::MIN),
                    None,
                )
            }),
        ),
        (
            "truncate week at chrono min (Fri)",
            Box::new(|| {
                truncate(
                    ClockKind::Date,
                    "week",
                    &Temporal::Date(NaiveDate::from_ymd_opt(-262143, 1, 2).unwrap()),
                    None,
                )
            }),
        ),
        (
            "truncate week at chrono min (Sat)",
            Box::new(|| {
                truncate(
                    ClockKind::Date,
                    "week",
                    &Temporal::Date(NaiveDate::from_ymd_opt(-262143, 1, 3).unwrap()),
                    None,
                )
            }),
        ),
        (
            "truncate week at chrono min (Sun)",
            Box::new(|| {
                truncate(
                    ClockKind::Date,
                    "week",
                    &Temporal::Date(NaiveDate::from_ymd_opt(-262143, 1, 4).unwrap()),
                    None,
                )
            }),
        ),
        (
            "truncate week at chrono min localdatetime",
            Box::new(|| {
                truncate(
                    ClockKind::LocalDateTime,
                    "week",
                    &Temporal::LocalDateTime(NaiveDateTime::MIN),
                    None,
                )
            }),
        ),
        (
            "truncate week at chrono min datetime",
            Box::new(|| {
                truncate(
                    ClockKind::DateTime,
                    "week",
                    &Temporal::DateTime {
                        utc: NaiveDateTime::MIN,
                        offset: 0,
                        zone: Some("Z".into()),
                    },
                    None,
                )
            }),
        ),
        // weekyear sibling: ISO week-1 Monday of year -262143 precedes
        // NaiveDate::MIN; honest error via from_isoywd_opt, never a panic.
        (
            "truncate weekyear at chrono min",
            Box::new(|| {
                truncate(
                    ClockKind::Date,
                    "weekYear",
                    &Temporal::Date(NaiveDate::MIN),
                    None,
                )
            }),
        ),
        // Civil years beyond i32 wrapped into chrono range through `as i32`.
        (
            "truncate day on civil year wrapping into range",
            Box::new(|| {
                truncate(
                    ClockKind::Date,
                    "day",
                    &Temporal::CivilDate {
                        year: 4_294_967_297,
                        month: 1,
                        day: 1,
                    },
                    None,
                )
            }),
        ),
        (
            "truncate extras day wraps into range",
            Box::new(|| {
                truncate(
                    ClockKind::Date,
                    "day",
                    &date,
                    Some(&component_map(&[("day", Value::Int(4_294_967_297))])),
                )
            }),
        ),
    ];
    assert_each_errs_without_unwinding(cases);
}

/// The construction and parse family of the sweep: ISO duration
/// accumulation, offset and map-field magnitudes, and the `as`-cast
/// wraps of map fields, week dates and pattern fields.
#[test]
fn construct_and_parse_out_of_range_errors_not_panics() {
    let cases: Vec<OutOfRangeCase<'_>> = vec![
        // ISO duration accumulation overflow (months * 12, days +=, nanos +=).
        (
            "iso duration huge years",
            Box::new(|| parse_iso("duration", "P1000000000000000000000000Y")),
        ),
        (
            "iso duration huge repeated days",
            Box::new(|| parse_iso("duration", "P9000000000000000000D9000000000000000000D")),
        ),
        (
            "iso duration datetime-style huge year",
            Box::new(|| parse_iso("duration", "P9000000000000000000-01-01")),
        ),
        (
            "iso duration huge hours+minutes",
            Box::new(|| {
                parse_iso(
                    "duration",
                    "PT90000000000000000000000000H90000000000000000000000000M",
                )
            }),
        ),
        (
            "iso duration negation of min",
            Box::new(|| parse_iso("duration", "-P9000000000000000000Y")),
        ),
        // Timezone offset fields parsed into i32 arithmetic.
        (
            "time offset hour overflow",
            Box::new(|| parse_iso("time", "12:00+2147483647:00")),
        ),
        // Map-driven magnitude overflows in construction/truncation.
        (
            "duration map huge years",
            Box::new(|| {
                construct_duration(Some(&component_map(&[("years", Value::Float(1e300))])))
            }),
        ),
        (
            "time map millisecond u32 overflow",
            Box::new(|| {
                construct_time(Some(&component_map(&[
                    ("hour", Value::Int(1)),
                    ("millisecond", Value::Int(5_000_000_000)),
                ])))
            }),
        ),
        (
            "date map quarter u32 overflow",
            Box::new(|| {
                construct_date(Some(&component_map(&[
                    ("year", Value::Int(2024)),
                    ("quarter", Value::Int(2_000_000_000)),
                ])))
            }),
        ),
        // Repair round 2 sweep find: chrono's from_isoywd_opt computes
        // `year ± 1` internally *before* its range guard, so i32-extreme
        // years (reachable via the truncating `as i32` map casts) panicked
        // inside chrono. The guarded date_from_week rejects them first.
        (
            "week date map i32-min year",
            Box::new(|| {
                construct_date(Some(&component_map(&[
                    ("year", Value::Int(2_147_483_648)),
                    ("week", Value::Int(1)),
                ])))
            }),
        ),
        (
            "week date map i32-max year",
            Box::new(|| {
                construct_date(Some(&component_map(&[
                    ("year", Value::Int(2_147_483_647)),
                    ("week", Value::Int(52)),
                    ("dayOfWeek", Value::Int(6)),
                ])))
            }),
        ),
        (
            "week date string huge year",
            Box::new(|| parse_iso("date", "2147483647W526")),
        ),
        (
            "week date string negative huge year",
            Box::new(|| parse_iso("date", "-2147483648W011")),
        ),
        (
            "week date pattern huge year",
            Box::new(|| parse_pattern("datetime", "2147483647-W52-6", "YYYY-'W'ww-e")),
        ),
        // Map fields beyond u32/i32 wrapped into range through `as` casts.
        (
            "date map year wraps into range",
            Box::new(|| {
                construct_date(Some(&component_map(&[("year", Value::Int(4_294_967_297))])))
            }),
        ),
        (
            "date map month wraps into range",
            Box::new(|| {
                construct_date(Some(&component_map(&[
                    ("year", Value::Int(2024)),
                    ("month", Value::Int(4_294_967_297)),
                ])))
            }),
        ),
        (
            "time map hour wraps into range",
            Box::new(|| {
                construct_time(Some(&component_map(&[("hour", Value::Int(4_294_967_297))])))
            }),
        ),
        (
            "datetime map offset underflow at chrono min",
            Box::new(|| {
                construct_datetime(Some(&component_map(&[
                    ("year", Value::Int(-262143)),
                    ("month", Value::Int(1)),
                    ("day", Value::Int(1)),
                    ("timezone", Value::String("+99:99".into())),
                ])))
            }),
        ),
        (
            "pattern millis i64::MIN",
            Box::new(|| {
                parse_pattern(
                    "datetime",
                    "2015 Jan 1, -9223372036854775808 0 0",
                    "yyyy LLL d, A m s",
                )
            }),
        ),
    ];
    assert_each_errs_without_unwinding(cases);
}

/// The duration's sub-day tail moves an instant by whole seconds plus the
/// sub-second remainder, so only a magnitude whose result leaves the
/// datetime range errors — a seconds count past chrono's span, and one
/// past i64 itself — never a total that merely passes i64 nanoseconds.
#[test]
fn duration_tail_past_the_datetime_range_errors_not_panics() {
    let at = |nanos: i128| {
        add_duration(
            &Temporal::LocalDateTime(naive_utc(2024, 1, 1, 0, 0, 0)),
            &Temporal::Duration {
                months: 0,
                days: 0,
                nanos,
            },
        )
    };
    assert_each_errs_without_unwinding(
        [
            (
                "add_duration seconds beyond the datetime range",
                i128::from(i64::MAX) * NANOS_PER_SECOND,
            ),
            ("add_duration seconds beyond i64", i128::MAX),
        ]
        .map(|(label, nanos)| (label, move || at(nanos))),
    );
}

/// Duration components derived from the i128 nanosecond count must error
/// honestly when the total exceeds i64, instead of truncating through `as`
/// casts into garbage `Value::Int`s (memdb-merge/03-temporal-parse-safety
/// repair round 2). The `*OfSecond`/`*OfHour` splits are < 2^63 by
/// construction and keep working at the same magnitudes.
#[test]
fn duration_component_out_of_range_errors_not_garbage() {
    // nanos = 1e37 (duration({seconds: 1e28})): totals exceed i64.
    let huge = dur(0, 0, 10_000_000_000_000_000_000_000_000_000_000_000_000i128);
    let huge_neg = dur(
        0,
        0,
        -10_000_000_000_000_000_000_000_000_000_000_000_000i128,
    );
    assert_each_errs_without_unwinding(
        [
            "hours",
            "minutes",
            "seconds",
            "nanoseconds",
            "milliseconds",
            "microseconds",
        ]
        .into_iter()
        .flat_map(|k| {
            [&huge, &huge_neg].map(|d| (format!("component({k}) on {d:?}"), move || d.component(k)))
        }),
    );
    // In-range splits of the same value are unaffected.
    assert!(huge.component("minutesOfHour").is_ok());
    assert!(huge.component("secondsOfMinute").is_ok());
    assert!(huge.component("nanosecondsOfSecond").is_ok());
    assert!(huge.component("millisecondsOfSecond").is_ok());
    assert!(huge.component("microsecondsOfSecond").is_ok());
    // Months/days components never touch the i128 nanos.
    assert_eq!(huge.component("months"), Ok(Value::Int(0)));
    // Unknown keys stay None.
    assert!(huge.component("nope").is_err());
}

/// Week truncation reaches the first Monday inside chrono's range: the
/// Monday of the week containing `-262143-01-05` is the bound itself, and a
/// Tuesday of that week truncates back onto it.
#[test]
fn week_truncation_at_the_lower_bound() {
    let mon = Temporal::Date(NaiveDate::from_ymd_opt(-262143, 1, 5).unwrap());
    assert_eq!(truncate(ClockKind::Date, "week", &mon, None).unwrap(), mon);
    let tue = Temporal::Date(NaiveDate::from_ymd_opt(-262143, 1, 6).unwrap());
    assert_eq!(truncate(ClockKind::Date, "week", &tue, None).unwrap(), mon);
}

/// Boundary values at the chrono range edges keep producing correct results
/// where the result is representable: the units that never move past a bound
/// keep succeeding at `NaiveDate::MIN` and `NaiveDate::MAX`.
#[test]
fn truncation_at_the_chrono_bounds_still_works() {
    // Units that never move before the input keep working at NaiveDate::MIN.
    let min = Temporal::Date(NaiveDate::MIN);
    for unit in [
        "millennium",
        "century",
        "decade",
        "year",
        "quarter",
        "month",
        "day",
    ] {
        assert!(
            truncate(ClockKind::Date, unit, &min, None).is_ok(),
            "truncate({unit}) at NaiveDate::MIN must succeed"
        );
    }
    // Same at the upper bound for the units that only move backward.
    let max = Temporal::Date(NaiveDate::MAX);
    for unit in [
        "millennium",
        "century",
        "decade",
        "year",
        "weekYear",
        "quarter",
        "month",
        "week",
        "day",
    ] {
        assert!(
            truncate(ClockKind::Date, unit, &max, None).is_ok(),
            "truncate({unit}) at NaiveDate::MAX must succeed"
        );
    }
}

/// `duration.inSeconds` across the full chrono span is the exact i128 value
/// (previously a silent `PT0S` via `num_nanoseconds().unwrap_or(0)`).
#[test]
fn duration_in_seconds_spans_the_full_chrono_range() {
    let span = duration_between_unit(
        &Temporal::LocalDateTime(NaiveDateTime::MIN),
        &Temporal::LocalDateTime(NaiveDateTime::MAX),
        BetweenUnit::Seconds,
    )
    .unwrap();
    let days = (NaiveDate::MAX - NaiveDate::MIN).num_days();
    let expected = i128::from(days) * 86_400_000_000_000 + 86_399_999_999_999;
    assert_eq!(span, dur(0, 0, expected));
    assert_eq!(span.iso_string(), "PT4595796695H59M59.999999999S");
}

/// The field policy validates `dayOfWeek` to 1..=7 before the weekday
/// selector runs, so the extremes are typed rejections and the selector's
/// modulo mapping is reachable only for the legal range.
#[test]
fn day_of_week_outside_one_to_seven_is_a_typed_rejection() {
    let week_map = |dow: i64| {
        construct_date(Some(&component_map(&[
            ("year", Value::Int(2024)),
            ("week", Value::Int(1)),
            ("dayOfWeek", Value::Int(dow)),
        ])))
    };
    for rejected in [i64::MAX, i64::MIN, 0, -1, 8] {
        assert!(week_map(rejected).is_err(), "dayOfWeek {rejected}");
    }
    assert_eq!(week_map(1).unwrap().iso_string(), "2024-01-01");
    assert_eq!(week_map(7).unwrap().iso_string(), "2024-01-07");
}

/// In-range arithmetic right at the chrono boundary and large-but-valid civil
/// dates keep working (no regression to legitimate results).
#[test]
fn temporal_arith_in_range_still_works() {
    let date = Temporal::Date(NaiveDate::from_ymd_opt(2024, 1, 1).unwrap());
    let plus_one_month = add_duration(&date, &dur(1, 0, 0)).unwrap();
    assert_eq!(plus_one_month.iso_string(), "2024-02-01");
    // TCK-range civil dates (±999999999) still produce exact durations.
    let near = Temporal::CivilDate {
        year: -999_999_999,
        month: 1,
        day: 1,
    };
    let far = Temporal::CivilDate {
        year: 999_999_999,
        month: 1,
        day: 1,
    };
    let d = duration_between(&far, &near).unwrap();
    assert_eq!(d, dur(-23_999_999_976, 0, 0));
}
