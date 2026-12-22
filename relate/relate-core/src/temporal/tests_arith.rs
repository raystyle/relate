//! Temporal arithmetic tests: date and zoned-datetime plus/minus duration,
//! scaling and the civil-day pair, beside the functions they cover (the
//! cross-module temporal behavior stays in `tests.rs`, the
//! `duration.between` family in `tests_between.rs`, and the out-of-range
//! sweep in `tests_ranges.rs`). Split from the inline `mod tests` in
//! `arith.rs`.

use std::collections::BTreeMap;

use super::*;
use crate::temporal::{construct_date, construct_duration, parse_iso};
use crate::Value;

/// A `construct_duration` argument map from `(field, value)` pairs — the one
/// spelling of the integer-field fixtures these tests share.
fn dur_map(fields: &[(&str, i64)]) -> Value {
    Value::map(
        fields
            .iter()
            .map(|(key, value)| ((*key).into(), Value::Int(*value)))
            .collect::<BTreeMap<_, _>>(),
    )
}

#[test]
fn date_plus_fractional_duration() {
    let date = construct_date(Some(&Value::map(
        [
            ("year".into(), Value::Int(1984)),
            ("month".into(), Value::Int(10)),
            ("day".into(), Value::Int(11)),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>(),
    )))
    .unwrap();
    let dur = construct_duration(Some(&Value::map(
        [
            ("years".into(), Value::Float(12.5)),
            ("months".into(), Value::Float(5.5)),
            ("days".into(), Value::Float(14.5)),
            ("hours".into(), Value::Float(16.5)),
            ("minutes".into(), Value::Float(12.5)),
            ("seconds".into(), Value::Float(70.5)),
            ("nanoseconds".into(), Value::Int(3)),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>(),
    )))
    .unwrap();
    assert_eq!(
        add_duration(&date, &dur).unwrap().iso_string(),
        "1997-10-11"
    );
    assert_eq!(
        sub_duration(&date, &dur).unwrap().iso_string(),
        "1971-10-12"
    );
}

#[test]
fn date_plus_duration_months_and_neg_days() {
    let d = construct_duration(Some(&dur_map(&[
        ("months", 1),
        ("days", -14),
        ("hours", 16),
        ("minutes", -12),
        ("seconds", 70),
    ])))
    .unwrap();
    let date = construct_date(Some(&Value::map(
        [
            ("year".into(), Value::Int(1984)),
            ("month".into(), Value::Int(10)),
            ("day".into(), Value::Int(11)),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>(),
    )))
    .unwrap();
    let sum = add_duration(&date, &d).unwrap();
    let diff = sub_duration(&date, &d).unwrap();
    assert_eq!(sum.iso_string(), "1984-10-28", "sum {sum:?}");
    assert_eq!(diff.iso_string(), "1984-09-25", "diff {diff:?}");
}

#[test]
fn scale_duration_half() {
    let d = construct_duration(Some(&dur_map(&[
        ("years", 12),
        ("months", 5),
        ("days", 14),
        ("hours", 16),
        ("minutes", 12),
        ("seconds", 70),
        ("nanoseconds", 1),
    ])))
    .unwrap();
    let half = scale_duration(&d, DurationScaling::Multiply, DurationFactor::Float(0.5)).unwrap();
    assert_eq!(half.iso_string(), "P6Y2M22DT13H21M8S");
}

/// Float scaling runs the reference engine's `DurationValue.approximate`
/// chain: each stored component scaled as one `double`, the fraction of
/// each tier cascaded into the next smaller one, every whole part
/// truncated by the `long` cast. The stored nanosecond total is split
/// into its floored seconds and sub-second pair first, so a large factor
/// scales seconds in seconds — one nanosecond `double` rounds the total
/// above 2^53 nanoseconds (`duration('PT1H') * 1.0E15` answered
/// `PT999999999999999H57M7.932872704S`; the reference engine answers
/// `PT1000000000000000H`). The first four rows are live-pinned against
/// Neo4j 2026.11; the rest pin the chain's sign, carry and truncation
/// behavior.
#[test]
fn scale_duration_float_matches_the_reference_chain() {
    for (spelling, factor, expected) in [
        // The reference engine's answers, live-pinned (Neo4j 2026.11):
        // the month-fraction cascade perturbs the last nanosecond…
        (
            "P-54Y-1M-28DT-10H-15M-30.5S",
            1.5,
            "P-81Y-1M-57DT-20H-37M-48.750000001S",
        ),
        // …or lands exactly, by the same chain.
        (
            "P-81Y-1M-57DT-20H-37M-48.5S",
            1.5,
            "P-121Y-7M-100DT-48H-11M-15.75S",
        ),
        // Seconds scale in seconds: the exact 3.6e18, never a rounded
        // 3.6e27-nanosecond total.
        ("PT1H", 1.0e15, "PT1000000000000000H"),
        ("PT-8H-15M-30S", 1.0e10, "PT-82583333333H-20M"),
        // Agreed-on shapes from the same report.
        ("PT1S", 3.5, "PT3.5S"),
        ("PT1M", 0.1, "PT6S"),
        ("PT1H", 10000000000.0, "PT10000000000H"),
        // Sign and carry behavior of the cascade: the month fraction
        // carries 15.2184375 average days down, each tier truncating.
        ("P1M", 0.5, "P15DT5H14M33S"),
        ("P-1M", 0.5, "P-15DT-5H-14M-33S"),
        ("P1D", 1.5, "P1DT12H"),
        // A negative factor flips every component; the floored stored
        // pair (seconds -2, nanos 5e8) scales to exactly -3 seconds.
        ("PT1.5S", -2.0, "PT-3S"),
        // A negative fractional seconds spelling carries the floor.
        ("PT-30.5S", 2.0, "PT-1M-1S"),
        // Zero and identity factors.
        ("P1Y1DT1S", 0.0, "PT0S"),
        // A sub-nanosecond remainder drops at the final cast.
        ("PT0.5S", 0.5, "PT0.25S"),
        ("PT1S", 0.0000000001, "PT0S"),
        // Fractional factors.
        ("PT2H", 0.25, "PT30M"),
        ("PT1H", 1.0 / 3.0, "PT20M"),
    ] {
        let d = parse_iso("duration", spelling).unwrap();
        assert_eq!(
            scale_duration(&d, DurationScaling::Multiply, DurationFactor::Float(factor))
                .unwrap()
                .iso_string(),
            expected,
            "duration('{spelling}') * {factor}"
        );
    }
}

/// Multiply by a float factor — the scaling the table tests read.
fn times(d: &Temporal, factor: f64) -> crate::Result<Temporal> {
    scale_duration(d, DurationScaling::Multiply, DurationFactor::Float(factor))
}

/// The reference's invalid-duration rejection, spelled by hand (a pin
/// never composes its expectation from the helper it pins): an
/// `ArgumentError` naming what the failing operation held.
fn invalid(description: &str) -> Error {
    Error::argument_overflow(format!(
        "Invalid value for duration, will cause overflow. Value was {description}"
    ))
}

/// The reference's multiply sentence for an integer factor, spelled by
/// hand.
fn multiply_overflow(duration: &str, factor: &str) -> Error {
    Error::argument_overflow(format!(
        "Can not multiply duration {duration} with {factor} without causing overflow."
    ))
}

/// A non-finite scale factor reaches the approximate chain: a zero
/// component times infinity (or any component times NaN) is a NaN lane,
/// and a non-zero month lane times infinity is an infinite one — both
/// the reference's invalid-duration rejection naming the double as Java
/// renders it.
#[test]
fn a_non_finite_scale_factor_rejects_the_lane() {
    for (spelling, factor, named) in [
        ("PT0S", f64::INFINITY, "NaN"),
        // The months lane is read first: zero times infinity is its NaN.
        ("PT1S", f64::INFINITY, "NaN"),
        ("PT1S", f64::NEG_INFINITY, "NaN"),
        ("P1D", f64::INFINITY, "NaN"),
        ("PT1S", f64::NAN, "NaN"),
        ("P1M", f64::NAN, "NaN"),
        ("P1M", f64::INFINITY, "Infinity"),
        ("P1M", f64::NEG_INFINITY, "-Infinity"),
    ] {
        let d = parse_iso("duration", spelling).unwrap();
        assert_eq!(
            times(&d, factor),
            Err(invalid(named)),
            "{spelling} * {factor}"
        );
    }
}

/// An out-of-range lane double is the invalid-duration rejection naming
/// the double (Java's `Double.toString`); the lanes are checked months
/// first. An integer factor's lane past `long` keeps the multiply
/// sentence with `Long(n)`.
#[test]
fn an_out_of_range_lane_names_the_double() {
    let cases: [(&str, DurationScaling, DurationFactor, Error); 6] = [
        (
            "P1Y2M3DT4.5S",
            DurationScaling::Multiply,
            DurationFactor::Float(1e300),
            invalid("1.4E301"),
        ),
        (
            "PT-0.5S",
            DurationScaling::Multiply,
            DurationFactor::Float(-1.2345675e300),
            invalid("1.2345675E300"),
        ),
        (
            "P1M",
            DurationScaling::Multiply,
            DurationFactor::Float(123456789.123e15),
            invalid("1.23456789123E23"),
        ),
        (
            "P3M",
            DurationScaling::Multiply,
            DurationFactor::Integer(4611686018427387904),
            multiply_overflow("P3M", "Long(4611686018427387904)"),
        ),
        (
            "PT1S",
            DurationScaling::Divide,
            DurationFactor::Float(1e-310),
            invalid("Infinity"),
        ),
        (
            "-P1M",
            DurationScaling::Divide,
            DurationFactor::Float(-0.0),
            invalid("Infinity"),
        ),
    ];
    for (spelling, scaling, factor, expected) in cases {
        let d = parse_iso("duration", spelling).unwrap();
        assert_eq!(
            scale_duration(&d, scaling, factor),
            Err(expected),
            "{spelling} {scaling:?} {factor:?}"
        );
    }
}

/// Division divides each lane (the reference's `div`), never multiplies
/// by the reciprocal — `49 * (1 / 49)` truncates to zero where `49 / 49`
/// is one (probed live, Neo4j 2026.10.1). A float zero divisor is no
/// error of its own: a non-zero month lane overflows, a zero lane is the
/// NaN rejection the chain answers for every zero-over-zero lane.
#[test]
fn division_divides_each_lane() {
    let divide = |spelling: &str, divisor: DurationFactor| {
        let d = parse_iso("duration", spelling).unwrap();
        scale_duration(&d, DurationScaling::Divide, divisor).map(|t| t.iso_string())
    };
    for (spelling, divisor, expected) in [
        (
            "PT0.000000049S",
            DurationFactor::Integer(49),
            "PT0.000000001S",
        ),
        ("P49D", DurationFactor::Integer(49), "P1D"),
        ("P49M", DurationFactor::Float(49.0), "P1M"),
        (
            "PT0.000000033S",
            DurationFactor::Float(1.1),
            "PT0.000000029S",
        ),
        (
            "P33D",
            DurationFactor::Float(1.1),
            "P29DT23H59M59.999999999S",
        ),
        ("PT2H", DurationFactor::Integer(4), "PT30M"),
        ("P1M", DurationFactor::Integer(2), "P15DT5H14M33S"),
    ] {
        assert_eq!(
            divide(spelling, divisor).as_deref(),
            Ok(expected),
            "{spelling} / {divisor:?}"
        );
    }
    assert_eq!(
        divide("P1M1D", DurationFactor::Float(0.0)),
        Err(invalid("Infinity"))
    );
    assert_eq!(
        divide("P1D", DurationFactor::Float(0.0)),
        Err(invalid("NaN"))
    );
}

/// A scaled duration whose seconds field leaves the `i64` range is the
/// reference's multiply overflow, not a silently larger duration:
/// `duration({seconds: i64::MAX}) * 2.0` stays inside the `i128`
/// nanosecond field but doubles an unrepresentable seconds field.
#[test]
fn scaling_past_the_i64_seconds_field_is_an_error() {
    let max = construct_duration(Some(&dur_map(&[("seconds", i64::MAX)]))).unwrap();
    // The unscaled and identity-scaled forms are representable.
    assert!(times(&max, 1.0).is_ok());
    assert_eq!(times(&max, 2.0), Err(invalid("1.8446744073709552E19")));
    // The same bound applies to duration + duration.
    assert_eq!(
        add_duration(&max, &max),
        Err(Error::argument_overflow(
            "Can not add duration PT2562047788015215H30M7S and PT2562047788015215H30M7S \
             without causing overflow."
        ))
    );
}

/// A duration whose month field fits `i64` but whose average length in
/// seconds does not is an overflow (Neo4j's second bound) at every producer:
/// the map constructor, the ISO parser and scaling all reject the same
/// value. Verified against Neo4j 5 (`duration({months: 4000000000000})` →
/// "Invalid value for duration, will cause overflow"; `duration('P4000000000000M')`
/// and `duration({months: 4000000000000}) * 1.0` fail identically).
#[test]
fn the_average_length_bound_applies_to_every_producer() {
    // 4e12 months fits `i64` but is ~1.05e19 average seconds.
    let months = 4_000_000_000_000i64;
    let invalid_months = Error::argument_overflow(
        "Invalid value for duration, will cause overflow. \
         Value was months=4000000000000, days=0, seconds=0, nanos=0",
    );
    assert_eq!(
        construct_duration(Some(&dur_map(&[("months", months)]))),
        Err(invalid_months.clone())
    );
    assert_eq!(
        parse_iso("duration", "P4000000000000M"),
        Err(invalid_months.clone())
    );
    let value = Temporal::Duration {
        months,
        days: 0,
        nanos: 0,
    };
    assert_eq!(
        scale_duration(
            &value,
            DurationScaling::Multiply,
            DurationFactor::Float(1.0)
        ),
        Err(invalid_months.clone())
    );
    assert_eq!(
        add_duration(&value, &value),
        Err(Error::argument_overflow(
            "Invalid value for duration, will cause overflow. \
             Value was months=8000000000000, days=0, seconds=0, nanos=0"
        ))
    );
}

/// ADR-0325: the one civil-day count, from the proleptic Gregorian epoch
/// origin — civil-date arithmetic and the Bolt Date struct both read it.
#[test]
fn civil_epoch_days_counts_from_the_epoch() {
    assert_eq!(civil_epoch_days(1970, 1, 1), 0);
    assert_eq!(civil_epoch_days(2024, 1, 2), 19724);
    assert_eq!(civil_epoch_days(1969, 12, 31), -1);
}

/// The inverse holds over leap-day edges and both eras: every round trip
/// returns the input triple, including the Julian-era dates the proleptic
/// calendar spans.
#[test]
fn civil_from_days_inverts_civil_epoch_days() {
    for &(y, m, d) in &[
        (1970i64, 1u32, 1u32),
        (2024, 1, 2),
        (1969, 12, 31),
        (2000, 2, 29),
        (1900, 2, 28),
        (2100, 3, 1),
        (1, 1, 1),
        (-1, 12, 31),
    ] {
        let days = civil_epoch_days(y, m, d);
        assert_eq!(civil_from_days(days), (y, m, d));
    }
    assert_eq!(civil_from_days(0), (1970, 1, 1));
}

/// Negating a duration at the inclusive bound can step one second past it
/// (`duration_checked` floors a negative nanosecond remainder), so
/// subtraction — the additive twin that negates its right operand through
/// the same assembly seam — reports the interval-field overflow instead
/// of building an out-of-bound value. (Unary `-` on a duration is the
/// typed mismatch the compile-time gate carries, never this seam.)
#[test]
fn subtracting_a_bound_edge_duration_is_the_interval_field_overflow() {
    let edge_nanos = field::MAX_DURATION_SECONDS * 1_000_000_000 + 1;
    // The positive value is inside the inclusive bound ...
    assert!(Temporal::duration_checked(0, 0, edge_nanos).is_ok());
    let edge = Temporal::Duration {
        months: 0,
        days: 0,
        nanos: edge_nanos,
    };
    let zero = Temporal::Duration {
        months: 0,
        days: 0,
        nanos: 0,
    };
    // ... while its negation (zero minus the edge) is one second past it.
    assert!(sub_duration(&zero, &edge).is_err());
    // A representable negation stays accepted.
    let small = Temporal::Duration {
        months: 0,
        days: 0,
        nanos: 1_000_000_000,
    };
    assert!(sub_duration(&zero, &small).is_ok());
}

/// A time has no date, so a duration's calendar components are dropped on
/// the clock-only kinds — the mirror of [`add_to_date`]'s sub-day
/// truncation: only the sub-day tail shifts the time of day, wrapping
/// within the day (the reference engine's `time`/`localtime` arithmetic
/// answers the same).
#[test]
fn clock_only_duration_addition_drops_the_calendar_components() {
    let dur = construct_duration(Some(&dur_map(&[
        ("years", 12),
        ("months", 5),
        ("days", 14),
        ("hours", 16),
        ("minutes", 12),
        ("seconds", 70),
        ("nanoseconds", 2),
    ])))
    .unwrap();
    let lt = parse_iso("localtime", "12:31:14.000000001").unwrap();
    assert_eq!(
        add_duration(&lt, &dur).unwrap().iso_string(),
        "04:44:24.000000003"
    );
    let t = parse_iso("time", "12:31:14.000000001+01:00").unwrap();
    assert_eq!(
        add_duration(&t, &dur).unwrap().iso_string(),
        "04:44:24.000000003+01:00"
    );
}

/// The `kind` value `value` plus `dur`, spelled once, at the
/// full-precision rendering every string surface carries — the one add
/// seam the fixtures below differ from only in how they build the
/// duration operand.
fn shifted(kind: &str, value: &str, dur: &Temporal) -> crate::Result<String> {
    add_duration(&parse_iso(kind, value)?, dur).map(|t| t.full_seconds_string())
}

/// [`shifted`]'s subtract twin.
fn shifted_back(kind: &str, value: &str, dur: &Temporal) -> crate::Result<String> {
    sub_duration(&parse_iso(kind, value)?, dur).map(|t| t.full_seconds_string())
}

/// The `datetime + duration` answer these zoned tests pin.
fn zoned_sum(dt: &str, dur: &str) -> crate::Result<String> {
    shifted("datetime", dt, &parse_iso("duration", dur)?)
}

/// The `datetime - duration` answer — [`zoned_sum`]'s subtract twin.
fn zoned_diff(dt: &str, dur: &str) -> crate::Result<String> {
    shifted_back("datetime", dt, &parse_iso("duration", dur)?)
}

/// A duration's calendar components move a zoned datetime's wall clock
/// civilly, and the offset re-resolves in the value's zone: one day across
/// the 2024-03-31 Stockholm spring-forward keeps the 12:00 wall time and
/// takes the +02:00 offset the zone has on the new day — not the +01:00
/// the value carried in with.
#[test]
fn zoned_datetime_plus_a_day_across_dst_re_resolves_the_offset() {
    assert_eq!(
        zoned_sum("2024-03-30T12:00[Europe/Stockholm]", "P1D").unwrap(),
        "2024-03-31T12:00:00+02:00[Europe/Stockholm]"
    );
    // A day nowhere near a transition moves nothing: same wall time, same
    // offset — the engines agree there.
    assert_eq!(
        zoned_sum("2024-03-10T12:00[Europe/Stockholm]", "P1D").unwrap(),
        "2024-03-11T12:00:00+01:00[Europe/Stockholm]"
    );
}

/// A duration's sub-day component moves the UTC instant, so the wall time
/// follows the offset change: `PT24H` across the spring-forward keeps the
/// instant (13:00 at the new offset) and across the fall-back keeps it
/// (11:00 at the new offset) — never the same wall time at the old offset.
#[test]
fn zoned_datetime_plus_sub_day_duration_moves_the_instant() {
    assert_eq!(
        zoned_sum("2024-03-30T12:00[Europe/Stockholm]", "PT24H").unwrap(),
        "2024-03-31T13:00:00+02:00[Europe/Stockholm]"
    );
    assert_eq!(
        zoned_sum("2024-10-26T12:00[Europe/Stockholm]", "PT24H").unwrap(),
        "2024-10-27T11:00:00+01:00[Europe/Stockholm]"
    );
}

/// A sub-day shift that lands the instant just past a spring-forward
/// transition resolves at the offset the zone has there: 01:30+01:00 plus
/// thirty minutes is the 01:00Z instant, which Stockholm reads as
/// 03:00+02:00 — the wall clock never passes through the nonexistent
/// 02:00.
#[test]
fn zoned_datetime_plus_sub_day_duration_into_a_gap_resolves_at_the_instant() {
    assert_eq!(
        zoned_sum("2024-03-31T01:30[Europe/Stockholm]", "PT30M").unwrap(),
        "2024-03-31T03:00:00+02:00[Europe/Stockholm]"
    );
}

/// Subtraction takes the same path with negated components: a day back
/// across the spring-forward keeps the wall time and re-resolves to the
/// offset the zone has on the earlier day.
#[test]
fn zoned_datetime_minus_a_day_across_dst_re_resolves_the_offset() {
    assert_eq!(
        zoned_diff("2024-03-31T12:00[Europe/Stockholm]", "P1D").unwrap(),
        "2024-03-30T12:00:00+01:00[Europe/Stockholm]"
    );
}

/// An offset-only spelling carries no zone calendar, so every duration
/// component moves the wall clock at the constant offset — the engines
/// agree on a fixed-offset value crossing a DST change.
#[test]
fn offset_only_datetime_plus_duration_keeps_the_offset() {
    assert_eq!(
        zoned_sum("2024-03-30T12:00+01:00", "P1D").unwrap(),
        "2024-03-31T12:00:00+01:00"
    );
}

/// A sub-day shift inside a DST fall-back overlap moves the instant, so
/// each occurrence of the ambiguous wall clock advances to its own next
/// wall clock — the two spellings of 02:30 on 2024-10-27 land one hour
/// apart, exactly as their instants are.
#[test]
fn zoned_datetime_plus_sub_day_duration_in_an_overlap_keeps_the_instant() {
    assert_eq!(
        zoned_sum("2024-10-27T02:30+02:00[Europe/Stockholm]", "PT1H").unwrap(),
        "2024-10-27T02:30:00+01:00[Europe/Stockholm]"
    );
    assert_eq!(
        zoned_sum("2024-10-27T02:30+01:00[Europe/Stockholm]", "PT1H").unwrap(),
        "2024-10-27T03:30:00+01:00[Europe/Stockholm]"
    );
}

/// The calendar components apply as two steps — months, then days — and
/// each step re-resolves the offset at the zone's reading of its own wall
/// clock, the order the reference engine applies them in: a two-month
/// shift that lands in the 2024-03-31 gap shifts the clock forward to
/// 03:30 before the day shift runs, so `P2M1D` from 2024-01-31T02:30
/// reaches 04-01T03:30 — not the 02:30 a combined month-and-day shift
/// would land on.
#[test]
fn zoned_datetime_months_and_days_are_separate_civil_steps() {
    assert_eq!(
        zoned_sum("2024-01-31T02:30[Europe/Stockholm]", "P2M1D").unwrap(),
        "2024-04-01T03:30:00+02:00[Europe/Stockholm]"
    );
}

/// A calendar step that lands in a DST fall-back overlap keeps the value's
/// own offset while it stays valid — the reference engine's preferred
/// offset — so a month back from the +01:00 winter side into the
/// 2024-10-27 overlap stays at +01:00 (the overlap's later occurrence),
/// not the earliest +02:00 one.
#[test]
fn zoned_datetime_calendar_step_into_an_overlap_prefers_the_current_offset() {
    assert_eq!(
        zoned_diff("2024-11-27T02:30+01:00[Europe/Stockholm]", "P1M").unwrap(),
        "2024-10-27T02:30:00+01:00[Europe/Stockholm]"
    );
}

/// `t + duration({seconds: s})` — the seconds-only operand the
/// large-seconds tests below share, through the one add seam.
fn plus_seconds(kind: &str, value: &str, seconds: i64) -> crate::Result<String> {
    shifted(
        kind,
        value,
        &construct_duration(Some(&dur_map(&[("seconds", seconds)])))?,
    )
}

/// A seconds total past the i64 nanosecond range (about 292 years) still
/// moves a datetime — the reference engine's answers: the same ~2022-year
/// span spelled in seconds lands where the day spelling's neighbourhood
/// does, never "out of range".
#[test]
fn seconds_past_the_i64_nanosecond_range_move_a_datetime() {
    let dt = "2024-02-29T10:15:30+02:00";
    assert_eq!(
        plus_seconds("datetime", dt, -63_800_000_000).unwrap(),
        "0002-06-03T12:02:10+02:00"
    );
    // The whole-days span back to 0001-01-01 in seconds — the count
    // `duration.inSeconds(date('2024-02-29'), date('0001-01-01'))` holds.
    assert_eq!(
        plus_seconds("datetime", dt, -63_844_761_600).unwrap(),
        "0001-01-01T10:15:30+02:00"
    );
    // Subtraction runs the same tail with the negated components.
    let forward = construct_duration(Some(&dur_map(&[("seconds", 63_800_000_000)]))).unwrap();
    assert_eq!(
        shifted_back("datetime", dt, &forward).unwrap(),
        "0002-06-03T12:02:10+02:00"
    );
    // The sub-second remainder floors with the seconds, as stored.
    let tail = construct_duration(Some(&dur_map(&[
        ("seconds", -63_800_000_000),
        ("nanoseconds", 1),
    ])))
    .unwrap();
    assert_eq!(
        shifted("datetime", dt, &tail).unwrap(),
        "0002-06-03T12:02:10.000000001+02:00"
    );
}

/// The civil and calendar-zoned datetime arms share the seconds tail, so
/// both carry a large seconds total too.
#[test]
fn seconds_past_the_i64_nanosecond_range_move_every_instant_kind() {
    assert_eq!(
        plus_seconds("localdatetime", "2024-02-29T10:15:30", -63_800_000_000).unwrap(),
        "0002-06-03T12:02:10"
    );
    assert_eq!(
        plus_seconds("datetime", "2024-02-29T10:15:30Z", 251_000_000_000).unwrap(),
        "9978-01-14T00:28:50Z"
    );
    assert!(plus_seconds(
        "datetime",
        "2024-02-29T10:15:30[Europe/Stockholm]",
        -63_800_000_000
    )
    .unwrap()
    .starts_with("0002-06-03T"));
}

/// A large seconds total reaches exactly the range edge a day total
/// already reached, and one second past it is still the range error —
/// the representable datetime range bounds the result, not the duration's
/// nanosecond width.
#[test]
fn large_seconds_still_reject_past_the_datetime_range() {
    let base = "2024-02-29T10:15:30Z";
    assert_eq!(
        plus_seconds("datetime", base, 8_208_557_675_069).unwrap(),
        "+262142-12-31T23:59:59Z"
    );
    assert_eq!(
        plus_seconds("datetime", base, 8_208_557_675_070),
        Err(range_err())
    );
    assert_eq!(
        plus_seconds("datetime", base, -8_336_310_430_530).unwrap(),
        "-262143-01-01T00:00:00Z"
    );
    assert_eq!(
        plus_seconds("datetime", base, -8_336_310_430_531),
        Err(range_err())
    );
    assert_eq!(plus_seconds("datetime", base, i64::MAX), Err(range_err()));
    assert_eq!(
        plus_seconds("localdatetime", "2024-02-29T10:15:30", i64::MIN),
        Err(range_err())
    );
}
