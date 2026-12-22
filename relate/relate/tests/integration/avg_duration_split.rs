//! avg() over durations through the full engine: the answer is the
//! reference engine's component running average — months, days, seconds
//! and sub-second nanoseconds averaged separately, then folded through
//! the approximate chain with avg's own whole-days normalize — so the
//! days/seconds split a duration was spelled with survives:
//! `[P1D, PT36H]` averages to `P1DT6H`, where the same total reached by
//! scaling the accumulated sum (`duration / n`, which does not
//! normalize) is `PT30H`. sum() over the same values stays the
//! component-wise sum both engines already agree on.

use crate::common;

use common::fixtures::connection;
use common::rows::scalar_one;
use relate::Value;

/// One avg()-over-durations query assertion: the scalar answer must be
/// the expected duration's ISO form.
fn assert_avg_dur(c: &mut relate::Connection, query: &str, expected: &str) {
    let answer = scalar_one(c, query);
    let Value::Temporal(actual) = answer else {
        panic!("{query}: avg did not answer a duration");
    };
    assert_eq!(actual.iso_string(), expected, "{query}");
}

/// The parity pins: every answer is the reference engine's component
/// average, each row a shape where a scaled sum of the same total would
/// answer differently — the days/seconds split (`P1DT6H` against the
/// sum's `PT30H`), a single value's own fold (`PT24H` → `P1D`),
/// month+day inputs keeping the month lane whole, and the manual
/// example's fractional seconds. The negative row keeps its seconds
/// lane: the whole-days fold is positive-only, as the reference engine's
/// is.
#[test]
fn avg_of_durations_keeps_the_reference_split() {
    let mut c = connection();
    for (query, expected) in [
        (
            "UNWIND [duration('P1D'), duration('PT36H')] AS d RETURN avg(d) AS a",
            "P1DT6H",
        ),
        (
            "UNWIND [duration('P2DT3H'), duration('PT1H45S')] AS d RETURN avg(d) AS a",
            "P1DT2H22.5S",
        ),
        ("UNWIND [duration('PT24H')] AS d RETURN avg(d) AS a", "P1D"),
        (
            "UNWIND [duration('P1M15D'), duration('P1M')] AS d RETURN avg(d) AS a",
            "P1M7DT12H",
        ),
        (
            "UNWIND [duration('-P1D'), duration('-PT36H')] AS d RETURN avg(d) AS a",
            "PT-30H",
        ),
        (
            "UNWIND [duration('PT1H'), duration('PT1H'), duration('PT1H')] AS d RETURN avg(d) AS a",
            "PT1H",
        ),
    ] {
        assert_avg_dur(&mut c, query, expected);
    }
}

/// sum() over the same durations is unchanged — the component-wise sum
/// both engines agree on, the regression guard for the avg fix.
#[test]
fn sum_of_durations_stays_the_componentwise_sum() {
    let mut c = connection();
    for (query, expected) in [
        (
            "UNWIND [duration('P1D'), duration('PT36H')] AS d RETURN sum(d) AS s",
            "P1DT36H",
        ),
        (
            "UNWIND [duration('P2DT3H'), duration('PT1H45S')] AS d RETURN sum(d) AS s",
            "P2DT4H45S",
        ),
    ] {
        let answer = scalar_one(&mut c, query);
        let Value::Temporal(actual) = answer else {
            panic!("{query}: sum did not answer a duration");
        };
        assert_eq!(actual.iso_string(), expected, "{query}");
    }
}

/// The grouped and DISTINCT spellings answer through the same component
/// average: per-group means keep each group's own split, DISTINCT folds
/// the retained operands through the same accumulator, and null
/// operands skip — an all-null sample answers null.
#[test]
fn avg_of_durations_groups_distinct_and_skips_nulls() {
    let mut c = connection();
    // One accumulator per group: group 1 keeps the days/seconds split,
    // group 2's single value folds to a whole day.
    let grouped: Vec<Vec<Value>> = common::rows::rows(
        &mut c,
        "UNWIND [[1, duration('P1D')], [1, duration('PT36H')], [2, duration('PT24H')]] AS p \
         RETURN p[0] AS g, avg(p[1]) AS a ORDER BY g",
    );
    assert_eq!(grouped.len(), 2, "the grouped average answers per group");
    for (row, (g, expected)) in [(1, "P1DT6H"), (2, "P1D")].iter().enumerate() {
        assert_eq!(grouped[row][0], Value::Int(*g), "row {row}: group key");
        let Value::Temporal(actual) = &grouped[row][1] else {
            panic!("row {row}: avg did not answer a duration");
        };
        assert_eq!(actual.iso_string(), *expected, "row {row}");
    }
    assert_avg_dur(
        &mut c,
        "UNWIND [duration('P1D'), duration('P1D')] AS d RETURN avg(DISTINCT d) AS a",
        "P1D",
    );
    assert_avg_dur(
        &mut c,
        "UNWIND [duration('P1D'), null] AS d RETURN avg(d) AS a",
        "P1D",
    );
    let answer = scalar_one(&mut c, "UNWIND [null, null] AS d RETURN avg(d) AS a");
    assert!(answer.is_null(), "an all-null sample answers null");
}
