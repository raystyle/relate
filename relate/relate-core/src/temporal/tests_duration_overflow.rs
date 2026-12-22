//! Duration overflow texts and exact integer scaling, each expectation the
//! reference engine's answer: a value the stored lanes cannot carry names
//! the lanes its producer passed to the constructor, a `double` lane past
//! `long` names the double, a combined lane past `long` is the
//! add/subtract sentence, and an integer factor multiplies each lane
//! exactly. Expectations are spelled by hand — a pin never composes its
//! text from the helper it pins.

use super::test_support::{component_map, duration as iso};
use super::*;
use crate::temporal::{construct_duration, parse_iso};
use crate::Value;

/// The reference's invalid-duration rejection naming `description`, an
/// `ArgumentError` under 22N28.
fn invalid_named(description: &str) -> Error {
    Error::argument_overflow(format!(
        "Invalid value for duration, will cause overflow. Value was {description}"
    ))
}

/// [`invalid_named`] for the constructor's four lanes.
fn invalid(months: i64, days: i64, seconds: i64, nanos: i64) -> Error {
    invalid_named(&format!(
        "months={months}, days={days}, seconds={seconds}, nanos={nanos}"
    ))
}

fn duration_map(fields: &[(&str, Value)]) -> crate::Result<Temporal> {
    construct_duration(Some(&component_map(fields)))
}

fn times(d: &Temporal, n: i64) -> crate::Result<Temporal> {
    scale_duration(d, DurationScaling::Multiply, DurationFactor::Integer(n))
}

fn nanos_of(t: &Temporal) -> i128 {
    match t {
        Temporal::Duration { nanos, .. } => *nanos,
        other => panic!("not a duration: {other:?}"),
    }
}

/// The map constructor names the lanes as passed, the sub-second lane
/// unnormalized.
#[test]
fn the_map_constructor_names_its_lanes() {
    assert_eq!(
        duration_map(&[("months", Value::Int(9_200_000_000_000_000_000))]),
        Err(invalid(9_200_000_000_000_000_000, 0, 0, 0))
    );
    assert_eq!(
        duration_map(&[("days", Value::Int(106_751_991_167_301))]),
        Err(invalid(0, 106_751_991_167_301, 0, 0))
    );
    assert_eq!(
        duration_map(&[
            ("seconds", Value::Int(i64::MAX)),
            ("nanoseconds", Value::Int(1_000_000_000))
        ]),
        Err(invalid(0, 0, i64::MAX, 1_000_000_000))
    );
    assert_eq!(
        duration_map(&[("years", Value::Int(4_000_000_000_000))]),
        Err(invalid(48_000_000_000_000, 0, 0, 0))
    );
}

/// The month term and the day term of the average-length guard each
/// overflow `long` on their own: a negative day term does not rescue a
/// month term past it.
#[test]
fn each_average_length_term_must_fit_long() {
    assert_eq!(
        duration_map(&[
            ("months", Value::Int(3_507_324_295_524)),
            ("days", Value::Int(-3_507_324_295_524)),
        ]),
        Err(invalid(3_507_324_295_524, -3_507_324_295_524, 0, 0))
    );
}

/// A float-built duration casts each lane — months, days, seconds,
/// sub-second nanoseconds, each in its own unit — to `long`: past it, the
/// invalid-duration rejection naming the lane's double as Java renders
/// it.
#[test]
fn a_float_lane_past_long_names_the_double() {
    for (field, value, named) in [
        ("months", 1e19, "1.0E19"),
        ("days", 1e19, "1.0E19"),
        ("seconds", 1e19, "1.0E19"),
        ("hours", 3e15, "1.08E19"),
        ("minutes", 1.6e17, "9.6E18"),
        ("milliseconds", 1e22, "1.0E28"),
        ("nanoseconds", 1e19, "1.0E19"),
        ("years", 1e18, "1.2E19"),
        ("weeks", 1e19, "7.0E19"),
        ("days", 1e300, "1.0E300"),
        ("days", f64::INFINITY, "Infinity"),
        ("days", f64::NAN, "NaN"),
    ] {
        assert_eq!(
            duration_map(&[(field, Value::Float(value))]),
            Err(invalid_named(named)),
            "{field}: {value}"
        );
    }
    // A lane that fits `long` but a duration the stored lanes cannot
    // carry stays the constructor's rejection.
    assert_eq!(
        duration_map(&[("days", Value::Float(1e17))]),
        Err(invalid(0, 100_000_000_000_000_000, 0, 0))
    );
    // The cascade folds the float seconds the way the reference does:
    // the whole second, then the nanoseconds of the remainder.
    assert_eq!(
        duration_map(&[("seconds", Value::Float(2.3))])
            .unwrap()
            .iso_string(),
        "PT2.299999999S"
    );
}

/// The integer map builder sums each lane exactly and names the lane's
/// own fields as the builder reads them when the sum leaves `long`.
#[test]
fn an_integer_lane_past_long_names_its_fields() {
    let big = Value::Int(i64::MAX);
    for (fields, named) in [
        (
            vec![("years", big.clone())],
            "years=9223372036854775807, months=0",
        ),
        (
            vec![("weeks", big.clone()), ("days", Value::Int(-i64::MAX))],
            "weeks=9223372036854775807, days=-9223372036854775807",
        ),
        (
            vec![("hours", Value::Int(2_562_047_788_015_216))],
            "hours=2562047788015216, minutes=0, seconds=0",
        ),
        (
            vec![("hours", big.clone()), ("minutes", Value::Int(-i64::MAX))],
            "hours=9223372036854775807, minutes=-9223372036854775807, seconds=0",
        ),
        (
            vec![("milliseconds", big.clone())],
            "milliseconds=9223372036854775807, microseconds=0, nanoseconds=0",
        ),
    ] {
        assert_eq!(duration_map(&fields), Err(invalid_named(named)), "{named}");
    }
}

/// The numeral spelling follows the reference's integer path: each
/// numeral a `long`, then the lane sentences in its order.
#[test]
fn the_numeral_spelling_names_its_path() {
    for (text, named) in [
        ("P99999999999999999999D", "99999999999999999999".to_string()),
        ("PT9223372036854775808S", "9223372036854775808".to_string()),
        ("-PT9223372036854775808S", "9223372036854775808".to_string()),
        (
            "P9223372036854775807Y",
            "years=9223372036854775807".to_string(),
        ),
        (
            "P9223372036854775807W",
            "weeks=9223372036854775807".to_string(),
        ),
        (
            "PT9223372036854775807H",
            "hours=9223372036854775807".to_string(),
        ),
        (
            "P1Y9223372036854775807M",
            "years=1, months=9223372036854775807".to_string(),
        ),
        (
            "PT9223372036854775807M",
            "months=0, days=0, hours=0, minutes=9223372036854775807, seconds=0, nanos=0"
                .to_string(),
        ),
        (
            "P4000000000000M",
            "months=4000000000000, days=0, seconds=0, nanos=0".to_string(),
        ),
        (
            "-P4000000000000M",
            "months=-4000000000000, days=0, seconds=0, nanos=0".to_string(),
        ),
        (
            "P1DT9223372036854775807S",
            "months=0, days=1, seconds=9223372036854775807, nanos=0".to_string(),
        ),
        ("P1000000000000000000000.5D", "1.0E21".to_string()),
    ] {
        assert_eq!(
            parse_iso("duration", text),
            Err(invalid_named(&named)),
            "{text}"
        );
    }
}

#[test]
fn addition_and_subtraction_name_their_lanes() {
    let day = iso("P106751991167300D");
    let one = iso("P1D");
    assert_eq!(
        add_duration(&day, &one),
        Err(invalid(0, 106_751_991_167_301, 0, 0))
    );
    let max = iso("PT9223372036854775807S");
    assert_eq!(
        add_duration(&max, &iso("PT1S")),
        Err(Error::argument_overflow(
            "Can not add duration PT2562047788015215H30M7S and PT1S without causing overflow."
        ))
    );
    // The right operand is named as written, not negated.
    assert_eq!(
        sub_duration(&iso("PT1S"), &iso("PT-9223372036854775807S")),
        Err(Error::argument_overflow(
            "Can not subtract duration PT1S and PT-2562047788015215H-30M-7S without causing overflow."
        ))
    );
}

/// An integer factor multiplies each stored lane exactly — no `double`
/// rounding above 2^53 — and a lane past `long` is the multiply sentence.
#[test]
fn an_integer_factor_scales_exactly() {
    let one_nano = iso("PT0.000000001S");
    assert_eq!(
        nanos_of(&times(&one_nano, 9_007_199_254_740_993).unwrap()),
        9_007_199_254_740_993
    );
    assert_eq!(
        nanos_of(&times(&iso("PT0.000000003S"), 3_074_457_345_618_258_602).unwrap()),
        9_223_372_036_854_775_806
    );
    assert_eq!(
        nanos_of(&times(&iso("PT1S"), i64::MAX).unwrap()),
        i128::from(i64::MAX) * 1_000_000_000
    );
    // A sub-second lane past `long` overflows the multiply even when the
    // normalized total would not.
    assert_eq!(
        times(&iso("PT0.999999999S"), i64::MAX),
        Err(Error::argument_overflow(
            "Can not multiply duration PT0.999999999S with Long(9223372036854775807) \
             without causing overflow."
        ))
    );
    assert_eq!(
        times(&iso("P3M"), 4_611_686_018_427_387_904),
        Err(Error::argument_overflow(
            "Can not multiply duration P3M with Long(4611686018427387904) \
             without causing overflow."
        ))
    );
    // Lanes that fit but a value the constructor cannot store.
    assert_eq!(
        times(&iso("P1D"), i64::MAX),
        Err(invalid(0, i64::MAX, 0, 0))
    );
    assert_eq!(
        times(&iso("P1M"), 4_611_686_018_427_387_904),
        Err(invalid(4_611_686_018_427_387_904, 0, 0, 0))
    );
}

/// A float factor and every divisor keep the `double` lanes.
#[test]
fn a_float_factor_keeps_double_lanes() {
    let scaled = scale_duration(
        &iso("PT0.000000001S"),
        DurationScaling::Multiply,
        DurationFactor::Float(9_007_199_254_740_993.0),
    )
    .unwrap();
    assert_eq!(nanos_of(&scaled), 9_007_199_254_740_992);
    assert_eq!(
        scale_duration(
            &iso("P1D"),
            DurationScaling::Multiply,
            DurationFactor::Float(1e17)
        ),
        Err(invalid(0, 100_000_000_000_000_000, 0, 0))
    );
    // Past `long` the lane's double is named, months first.
    assert_eq!(
        scale_duration(
            &iso("P1D"),
            DurationScaling::Multiply,
            DurationFactor::Float(1e300)
        ),
        Err(invalid_named("1.0E300"))
    );
}
