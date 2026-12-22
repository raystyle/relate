//! avg()'s duration fold tests — the component running averages, their
//! read off a stored duration, and the approximate-plus-normalize chain
//! that answers from them — beside the module that covers them
//! ([`super::avg`]), split from `tests_arith.rs` the way the
//! `between`/`tests_between` pair splits (the scaling tests stay in
//! `tests_arith.rs`).

use super::avg::{average_duration, DurationAverages};
use super::{scale_duration, DurationFactor, DurationScaling};
use super::{Temporal, NANOS_PER_SECOND};

/// One avg()-lane fixture: the four component running averages as a
/// literal, through the module's own test constructor, in the
/// months/days/seconds/nanoseconds order every `average_duration` test
/// reads.
fn avg_lanes(months: f64, days: f64, seconds: f64, nanos: f64) -> DurationAverages {
    DurationAverages::lanes(months, days, seconds, nanos)
}

/// One stored-duration fixture: months, days and total nanoseconds,
/// built through the one assembly seam so the fixtures carry only
/// representable triples.
fn stored_duration(months: i64, days: i64, nanos: i128) -> Temporal {
    Temporal::duration_checked(months, days, nanos)
        .expect("the fixture's stored triples are representable")
}

/// avg()'s fold keeps the days/seconds split: the component running
/// averages of `[P1D, PT36H]` (months 0, days 0.5, seconds 64800) reach
/// the same total the accumulated sum does, but the reference engine's
/// avg-only whole-days normalize splits it back — `P1DT6H`, where
/// scaling the sum by `1/n` (the `mul`/`div` chain, which does not
/// normalize) answers `PT30H`. A single value folds the same way: the
/// average of `[PT24H]` alone is `P1D`.
#[test]
fn avg_duration_folds_whole_days_out_of_the_seconds_lane() {
    let split = average_duration(avg_lanes(0.0, 0.5, 64800.0, 0.0)).unwrap();
    assert_eq!(split.iso_string(), "P1DT6H");
    // The scale chain over the same total, for contrast: no normalize.
    let sum = stored_duration(0, 1, 129_600 * NANOS_PER_SECOND);
    assert_eq!(
        scale_duration(&sum, DurationScaling::Multiply, DurationFactor::Float(0.5))
            .unwrap()
            .iso_string(),
        "PT30H"
    );
    // A single whole-day-of-seconds average folds on its own.
    let day = average_duration(avg_lanes(0.0, 0.0, 86_400.0, 0.0)).unwrap();
    assert_eq!(day.iso_string(), "P1D");
}

/// The manual example's fractional seconds survive the fold: averaging
/// `[P2DT3H, PT1H45S]` gives days 1 and seconds 7222.5, and the
/// sub-second fraction lands in the nanosecond lane — `P1DT2H22.5S`, the
/// output both engines agree on.
#[test]
fn avg_duration_keeps_the_manual_examples_fractional_seconds() {
    let avg = average_duration(avg_lanes(0.0, 1.0, 7222.5, 0.0)).unwrap();
    assert_eq!(avg.iso_string(), "P1DT2H22.5S");
}

/// Fractional lanes fold down the tiers the way the parse/construct
/// approximate chain does (`duration({months: 1.5})` and the average of
/// `1.5` months are the same fold), and a month lane above a fractional
/// day lane stays whole: averaging `[P1M15D, P1M]` answers `P1M7DT12H`.
#[test]
fn avg_duration_folds_fractions_down_the_tiers() {
    let months = average_duration(avg_lanes(1.5, 0.0, 0.0, 0.0)).unwrap();
    assert_eq!(months.iso_string(), "P1M15DT5H14M33S");
    let split = average_duration(avg_lanes(1.0, 7.5, 0.0, 0.0)).unwrap();
    assert_eq!(split.iso_string(), "P1M7DT12H");
    let half_second = average_duration(avg_lanes(0.0, 0.0, 0.0, 5e8)).unwrap();
    assert_eq!(half_second.iso_string(), "PT0.5S");
}

/// The whole-days fold is positive-only, as the reference engine's
/// `normalize` is: a negative average keeps its seconds lane — averaging
/// `[-P1D, -PT36H]` answers `PT-30H`, not `-P1DT6H` (the day fraction
/// truncates toward zero and joins the seconds lane as negative
/// nanoseconds).
#[test]
fn avg_duration_keeps_a_negative_average_in_seconds() {
    let avg = average_duration(avg_lanes(0.0, -0.5, -64800.0, 0.0)).unwrap();
    assert_eq!(avg.iso_string(), "PT-30H");
}

/// The lanes read the stored split: the months and days fields as
/// stored, the total nanoseconds through the floored seconds split —
/// `P1DT6H` reads (0, 1, 21600, 0), and a negative sub-second total
/// floors one second further with a non-negative remainder, the stored
/// model's own convention.
#[test]
fn avg_duration_lanes_read_the_stored_component_split() {
    let split = DurationAverages::of(&stored_duration(0, 1, 21_600 * NANOS_PER_SECOND)).unwrap();
    assert_eq!(split.lane_values(), (0.0, 1.0, 21600.0, 0.0));
    let floored = DurationAverages::of(&stored_duration(0, 0, -500_000_000)).unwrap();
    assert_eq!(floored.lane_values(), (0.0, 0.0, -1.0, 5e8));
}

/// A seconds lane at the `2^63` double — the image of a stored
/// `2^63`-seconds duration, the scaling path's inclusive bound — casts
/// back to `i64::MAX` the way the reference engine's saturating `(long)`
/// cast does, and the fold then carries the whole-days normalize to the
/// end: the average of that one duration is
/// `P106751991167300DT15H30M7S` (`i64::MAX` seconds as days plus the
/// 55,807-second remainder), not an overflow.
#[test]
fn avg_duration_saturates_the_two_pow_63_seconds_lane() {
    let max = stored_duration(0, 0, (1i128 << 63) * NANOS_PER_SECOND);
    let lanes = DurationAverages::of(&max).unwrap();
    assert_eq!(lanes.lane_values().2, super::exact::TWO_POW_63);
    let avg = average_duration(lanes).unwrap();
    assert_eq!(avg.iso_string(), "P106751991167300DT15H30M7S");
}
