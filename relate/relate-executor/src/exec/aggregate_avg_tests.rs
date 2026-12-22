//! The avg() behaviours' tests: the reference engine's incremental
//! average and its non-finite slow route, the exact-when-exact integer
//! arm, and the morsel merge's mean policy — split from
//! `aggregate_tests` so the avg behaviours have one file (stellar
//! round 3).

use super::aggregate_tests::run;
use super::test_support::{agg_fn, group_with_vals};
use crate::eval::{Aggregate, SumAcc};
use relate_core::temporal::Temporal;
use relate_core::Value;

/// A second in the total-nanosecond lane of the duration fixtures.
const SEC: i128 = 1_000_000_000;

/// One stored-duration fixture row: months, days and total nanoseconds.
type DurRow = (i64, i64, i128);

/// The one avg() answer assertion: destructure the answer as a float
/// (panicking on anything else) and compare NaN-tolerantly — equal bits,
/// or NaN equal to NaN. (The row number, not the operands' debug form,
/// names the failing row — keep debug-formatted `Value`s out of
/// assertion messages.)
fn assert_value(row: usize, value: Value, expected: f64) {
    let Value::Float(actual) = value else {
        panic!("row {row}: avg did not answer a float");
    };
    assert!(
        actual == expected || (actual.is_nan() && expected.is_nan()),
        "row {row}: avg = {actual}, expected {expected}"
    );
}

/// The one group-fold assertion the tables share: fold table `row`'s
/// operand values as a group, assert through [`assert_value`].
fn assert_avg(row: usize, values: &[Value], expected: f64) {
    assert_value(row, run(&group_with_vals(values), &agg_fn("avg")), expected);
}

/// The floats of a table row as operand values.
fn float_values(values: &[f64]) -> Vec<Value> {
    values.iter().map(|v| Value::Float(*v)).collect()
}

/// The integers of a table row as operand values.
fn int_values(values: &[i64]) -> Vec<Value> {
    values.iter().map(|v| Value::Int(*v)).collect()
}

/// The mean's accumulator over a run of operand values — each half of a
/// split sample builds one, through the canonical operand values (the
/// float and the duration merge tests alike).
fn running_mean(values: &[Value]) -> SumAcc {
    let mut acc = SumAcc::new(Aggregate::Avg);
    for value in values {
        acc.offer(value, "avg").unwrap();
    }
    acc
}

/// The avg() of `values` folded as two partial accumulators split at
/// `split` and merged — the morsel merge's path over the sample,
/// answering through [`assert_value`] like the group folds.
fn merged_avg(values: &[Value], split: usize) -> Value {
    let mut acc = running_mean(&values[..split]);
    acc.merge(running_mean(&values[split..]), "avg").unwrap();
    acc.finish_avg().unwrap()
}

/// avg() is a running mean, not a divided sum: an overflowing `f64` sum
/// would turn two max-double values into infinity, and a wrapped i64 sum
/// would turn the large-integer cases negative (the pinned large-float
/// and over-long-range integer averages). The mean is the incremental
/// average (`incremental_average`), with its non-finite slow route for
/// infinite/NaN operands and the rescaled finite-pair shift when two
/// finite operands' difference overflows — so the last float row
/// answers the finite mean (`3.3333333333333337e307`) instead of
/// overflowing to `-Infinity`.
#[test]
fn avg_does_not_overflow_through_an_accumulated_sum() {
    const DBL_MAX: f64 = f64::MAX;
    const MAX: i64 = i64::MAX;
    const MIN: i64 = i64::MIN;
    // The `[1e308, 1e308, -1e308]` row is a finite pair whose
    // difference (-2e308) overflows: the shift is formed from the
    // pre-divided operands, so the mean the pair implies survives.
    let cases: [(&[Value], f64); 10] = [
        (&[Value::Float(DBL_MAX), Value::Float(DBL_MAX)], DBL_MAX),
        (&[Value::Float(-DBL_MAX), Value::Float(-DBL_MAX)], -DBL_MAX),
        (&[Value::Float(DBL_MAX), Value::Float(-DBL_MAX)], 0.0),
        (
            &[Value::Float(DBL_MAX), Value::Float(1.0)],
            8.988465674311579e307,
        ),
        (
            &[
                Value::Float(1e308),
                Value::Float(1e308),
                Value::Float(-1e308),
            ],
            3.3333333333333337e307,
        ),
        (&[Value::Int(MAX), Value::Int(MAX)], 9.223372036854776e18),
        (
            &[Value::Int(MAX), Value::Int(MAX), Value::Int(MAX)],
            9.223372036854776e18,
        ),
        (&[Value::Int(MAX), Value::Int(1)], 4.611686018427388e18),
        (&[Value::Int(MIN), Value::Int(MIN)], -9.223372036854776e18),
        (&[Value::Int(MIN), Value::Int(-1)], -4.611686018427388e18),
    ];
    for (row, (values, expected)) in cases.iter().enumerate() {
        assert_avg(row, values, *expected);
    }
}

/// A finite pair whose difference overflows no longer turns the mean
/// into ±Infinity: the reference engine's finite answers, in both signs
/// and at the double range's edge, with ordinary lists unmoved.
#[test]
fn avg_of_huge_opposite_floats_keeps_the_finite_mean() {
    const DBL_MAX: f64 = f64::MAX;
    let cases: [(&[f64], f64); 8] = [
        (&[1e308, 1e308, -1e308], 3.3333333333333337e307),
        (&[-1e308, -1e308, 1e308], -3.3333333333333337e307),
        (&[1e308, -1e308, 1e308], 3.333333333333333e307),
        (&[-1e308, 1e308, 1e308], 3.333333333333333e307),
        (&[DBL_MAX, DBL_MAX, -DBL_MAX], 5.992310449541052e307),
        (&[-DBL_MAX, -DBL_MAX, DBL_MAX], -5.992310449541052e307),
        (&[1e308, 1e308], 1e308),
        (&[1e307, 1e307, -1e307], 3.333333333333334e306),
    ];
    for (row, (values, expected)) in cases.iter().enumerate() {
        assert_avg(row, &float_values(values), *expected);
    }
}

/// Inputs that are already infinite or NaN answer the slow route
/// directly: a finite value joining an infinite mean leaves it, and
/// opposite infinities make NaN — the values the pinned corpus carries
/// for these shapes (the divided sum agrees, so both ladders pin the
/// same values).
#[test]
fn avg_over_infinite_and_nan_inputs_follows_the_slow_route() {
    for (row, (values, expected)) in [
        (&[f64::NEG_INFINITY, 1.0][..], f64::NEG_INFINITY),
        (&[f64::INFINITY, 1.0][..], f64::INFINITY),
        (&[f64::INFINITY, f64::NEG_INFINITY][..], f64::NAN),
        (&[f64::NAN][..], f64::NAN),
    ]
    .iter()
    .enumerate()
    {
        assert_avg(row, &float_values(values), *expected);
    }
}

/// avg() of floats is the reference engine's incremental average, not a
/// divided sum: the two differ in the last ulp on ordinary lists, so the
/// parity pins are the recurrence's bit-exact answers (`[0.1, 0.2, 0.3]`
/// is 0.2; the divided sum answers 0.20000000000000004). A null operand
/// skips without entering the count.
#[test]
fn avg_of_floats_is_the_incremental_average_not_a_divided_sum() {
    let floats: [(&[f64], f64); 6] = [
        (&[0.1, 0.2, 0.3], 0.2),
        (&[0.1, 0.3], 0.2),
        (&[1.1, 2.2, 3.3], 2.2),
        (&[0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1], 0.1),
        (&[1e16, 1.0, 1.0], 3333333333333334.0),
        (&[1.0, 2.5], 1.75),
    ];
    for (row, (values, expected)) in floats.iter().enumerate() {
        assert_avg(row, &float_values(values), *expected);
    }
    // A null operand skips: the mean runs over the two floats only.
    assert_avg(
        floats.len(),
        &[Value::Float(0.1), Value::Null, Value::Float(0.3)],
        0.2,
    );
}

/// An all-integer sample stays on the exact divided integer sum —
/// integer averages are exact-when-exact, unchanged by the float
/// recurrence.
#[test]
fn avg_of_integers_stays_on_the_exact_divided_sum() {
    // The last row is a sample where the incremental recurrence would
    // answer 452748152820379.6: the exact arm's divided sum is the
    // answer, so this row detects which arm an all-integer sample
    // takes.
    for (row, (values, expected)) in [
        (&[1, 2, 4][..], 7.0 / 3.0),
        (&[2, 4][..], 3.0),
        (
            &[-338218467692688, 731165712624012, 965297213529815][..],
            452748152820379.7,
        ),
    ]
    .iter()
    .enumerate()
    {
        assert_avg(row, &int_values(values), *expected);
    }
}

/// A mixed INTEGER/FLOAT list follows the float recurrence, int-first
/// or float-first.
#[test]
fn avg_of_mixed_lists_follows_the_float_recurrence() {
    for (row, (values, expected)) in [
        (&[Value::Int(1), Value::Int(2), Value::Float(3.3)][..], 2.1),
        (&[Value::Float(3.3), Value::Int(2), Value::Int(1)][..], 2.1),
        (&[Value::Int(1), Value::Float(2.5)][..], 1.75),
        (&[Value::Float(2.5), Value::Int(1)][..], 1.75),
    ]
    .iter()
    .enumerate()
    {
        assert_avg(row, values, *expected);
    }
}

/// The zero-row group answers null (the all-null sample's null is
/// `avg_min_max_skip_nulls_and_all_null_is_null`'s pin, in
/// `aggregate_tests`).
#[test]
fn avg_of_the_zero_row_group_is_null() {
    assert_eq!(run(&[], &agg_fn("avg")), Value::Null);
}

/// The morsel merge's one mean policy: two partial accumulators over a
/// split sample answer what the same values in order answer — the
/// single-division shift on ordinary floats, and the count-weighted mean
/// of the pre-divided partials when huge-opposite partial means'
/// difference overflows — finite and within an ulp of the sequential
/// answer (`3.3333333333333337E307`), the order sensitivity a merged
/// float sum already carries. The opposite-max-double pair answers 0.0
/// as the sequential fold does.
#[test]
fn merged_partial_means_answer_the_sequential_recurrence() {
    for (row, (values, split, expected)) in [
        (&[2.5, 2.5, 7.5][..], 2, 4.166666666666667),
        (&[2.5, 2.5, 7.5][..], 1, 4.166666666666667),
        (&[0.1, 0.2, 0.3][..], 1, 0.2),
        (&[0.1, 0.2, 0.3][..], 2, 0.2),
        (&[1e308, 1e308, -1e308][..], 2, 3.333333333333333e307),
        (&[1e308, 1e308, -1e308][..], 1, 3.3333333333333337e307),
        (&[-1e308, -1e308, 1e308][..], 2, -3.333333333333333e307),
        (&[-1e308, -1e308, 1e308][..], 1, -3.3333333333333337e307),
        (
            &[f64::MAX, f64::MAX, -f64::MAX][..],
            2,
            5.992310449541053e307,
        ),
        (&[f64::MAX, -f64::MAX][..], 1, 0.0),
        (&[f64::INFINITY, 1.0][..], 1, f64::INFINITY),
        (&[f64::INFINITY, f64::NEG_INFINITY][..], 1, f64::NAN),
    ]
    .iter()
    .enumerate()
    {
        assert_value(row, merged_avg(&float_values(values), *split), *expected);
    }
}

/// One stored-duration fixture: months, days and total nanoseconds as
/// the operand values the duration rows share.
fn dur_values(rows: &[DurRow]) -> Vec<Value> {
    rows.iter()
        .map(|(months, days, nanos)| {
            Value::temporal(Temporal::Duration {
                months: *months,
                days: *days,
                nanos: *nanos,
            })
        })
        .collect()
}

/// The one avg()-over-durations assertion: the answer must be a duration
/// and equal the expected ISO form.
fn assert_dur(row: usize, value: Value, expected: &str) {
    let Value::Temporal(actual) = value else {
        panic!("row {row}: avg did not answer a duration");
    };
    assert_eq!(actual.iso_string(), expected, "row {row}");
}

/// avg() over durations is the reference engine's component running
/// average — months, days, seconds and sub-second nanoseconds averaged
/// separately, folded through the approximate chain with avg's own
/// whole-days normalize — so the days/seconds split survives:
/// `[P1D, PT36H]` answers `P1DT6H` (not the `PT30H` the same total
/// reaches as a scaled sum), the manual example's fractional seconds
/// stay (`P1DT2H22.5S`), a single `PT24H` folds to `P1D`, month+day
/// inputs keep the month lane whole (`P1M7DT12H`), and a negative
/// average keeps its seconds lane (`PT-30H` — the fold is positive-only,
/// as the reference engine's is).
#[test]
fn avg_of_durations_averages_the_components_and_keeps_the_split() {
    let cases: [(&[DurRow], &str); 6] = [
        (&[(0, 1, 0), (0, 0, 129_600 * SEC)], "P1DT6H"),
        (&[(0, 2, 10_800 * SEC), (0, 0, 3_645 * SEC)], "P1DT2H22.5S"),
        (&[(0, 0, 86_400 * SEC)], "P1D"),
        (&[(1, 15, 0), (1, 0, 0)], "P1M7DT12H"),
        (&[(0, -1, 0), (0, 0, -129_600 * SEC)], "PT-30H"),
        (
            &[
                (0, 0, 3_600 * SEC),
                (0, 0, 3_600 * SEC),
                (0, 0, 3_600 * SEC),
            ],
            "PT1H",
        ),
    ];
    for (row, (rows, expected)) in cases.iter().enumerate() {
        assert_dur(
            row,
            run(&group_with_vals(&dur_values(rows)), &agg_fn("avg")),
            expected,
        );
    }
}

/// sum() over the same durations stays the component-wise sum — both
/// engines agree on it, and the avg fix must not move it: `[P1D, PT36H]`
/// sums to `P1DT36H`, the manual pair to `P2DT4H45S`.
#[test]
fn sum_of_durations_stays_the_componentwise_sum() {
    for (row, (rows, expected)) in [
        (&[(0, 1, 0), (0, 0, 129_600 * SEC)][..], "P1DT36H"),
        (
            &[(0, 2, 10_800 * SEC), (0, 0, 3_645 * SEC)][..],
            "P2DT4H45S",
        ),
    ]
    .iter()
    .enumerate()
    {
        let answer = run(&group_with_vals(&dur_values(rows)), &agg_fn("sum"));
        let Value::Temporal(actual) = answer else {
            panic!("row {row}: sum did not answer a duration");
        };
        assert_eq!(actual.iso_string(), *expected, "row {row}");
    }
}

/// The morsel merge's duration lanes: two partial accumulators over a
/// split duration sample answer what the sequential fold answers — every
/// lane merges through the same one-shift mean form the numeric arm
/// uses, so a split sample cannot land on a different days/seconds
/// split than the in-order one.
#[test]
fn merged_partial_duration_means_answer_the_sequential_fold() {
    let pair = dur_values(&[(0, 1, 0), (0, 0, 129_600 * SEC)]);
    let mixed = dur_values(&[
        (0, 0, 3_600 * SEC),
        (0, 0, 3_600 * SEC),
        (0, 0, 3_600 * SEC),
        (0, 0, 7_200 * SEC),
    ]);
    for (row, (values, expected)) in [(&pair[..], "P1DT6H"), (&mixed[..], "PT1H15M")]
        .iter()
        .enumerate()
    {
        // 0 and len keep one partial empty, exercising the empty-state
        // adoption and no-op arms of the merge alongside the pairwise
        // ones.
        for split in 0..=values.len() {
            assert_dur(row, merged_avg(values, split), expected);
        }
    }
}
