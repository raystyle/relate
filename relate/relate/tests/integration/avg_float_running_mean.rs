//! avg() of numbers through the full engine: the float answer is the
//! reference engine's incremental average (`avg += (x - avg) / count`
//! with its non-finite slow route), so ordinary float lists match
//! bit for bit where a divided sum is one ulp off —
//! `avg([0.1, 0.2, 0.3])` is 0.2, not 0.20000000000000004. All-integer
//! samples keep the exact divided integer sum. When a finite pair's
//! difference overflows, rescaling the operands before they meet keeps
//! the finite mean — both `[±max, ∓max]` (0.0) and
//! `[1e308, 1e308, -1e308]` (`3.3333333333333337e307`) follow this rule
//! rather than overflowing to ±Infinity.

use crate::common;

use common::fixtures::connection;
use common::rows::scalar_one;
use relate::Value;

/// One avg() query assertion: the scalar answer must be the expected
/// float, NaN counting as equal to NaN.
fn assert_avg(c: &mut relate::Connection, query: &str, expected: f64) {
    let answer = scalar_one(c, query);
    let Value::Float(actual) = answer else {
        panic!("{query}: avg did not answer a float");
    };
    assert!(
        actual == expected || (actual.is_nan() && expected.is_nan()),
        "{query}: avg = {actual}, expected {expected}"
    );
}

/// The parity pins: every answer is the reference engine's bit-exact
/// incremental average, each one a shape where the divided sum differs.
#[test]
fn avg_of_floats_matches_the_reference_incremental_average() {
    let mut c = connection();
    for (query, expected) in [
        ("UNWIND [0.1, 0.2, 0.3] AS i RETURN avg(i) AS x", 0.2),
        ("UNWIND [0.1, 0.3] AS i RETURN avg(i) AS x", 0.2),
        ("UNWIND [1.1, 2.2, 3.3] AS i RETURN avg(i) AS x", 2.2),
        (
            "UNWIND [0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1] AS i RETURN avg(i) AS x",
            0.1,
        ),
        (
            "UNWIND [1e16, 1.0, 1.0] AS i RETURN avg(i) AS x",
            3333333333333334.0,
        ),
    ] {
        assert_avg(&mut c, query, expected);
    }
}

/// The slow route's answers, end to end: a finite value joining an
/// infinite mean leaves it, and opposite infinities make NaN — the
/// values the pinned corpus carries for these shapes.
#[test]
fn avg_over_infinities_and_nan_follows_the_slow_route() {
    let mut c = connection();
    for (query, expected) in [
        ("UNWIND [1 / 0.0, 1] AS i RETURN avg(i) AS x", f64::INFINITY),
        (
            "UNWIND [-1 / 0.0, 1] AS i RETURN avg(i) AS x",
            f64::NEG_INFINITY,
        ),
        (
            "UNWIND [1 / 0.0, -1 / 0.0] AS i RETURN avg(i) AS x",
            f64::NAN,
        ),
        ("UNWIND [1, 0.0 / 0.0] AS i RETURN avg(i) AS x", f64::NAN),
        ("UNWIND [0.0 / 0.0] AS i RETURN avg(i) AS x", f64::NAN),
    ] {
        assert_avg(&mut c, query, expected);
    }
}

/// The large-float pins stay: equal max-doubles average to the max
/// double (the incremental step never sums), and the opposite
/// max-double pair keeps its finite 0.0 through the same rescaled
/// finite-pair difference rule that preserves `[1e308, 1e308, -1e308]`.
#[test]
fn avg_over_large_floats_keeps_its_pinned_answers() {
    let mut c = connection();
    for (query, expected) in [
        (
            "UNWIND [1.7976931348623157E308, 1.7976931348623157E308] AS i RETURN avg(i) AS x",
            f64::MAX,
        ),
        (
            "UNWIND [1.7976931348623157E308, -1.7976931348623157E308] AS i RETURN avg(i) AS x",
            0.0,
        ),
        (
            "UNWIND [-1.7976931348623157E308, 1.7976931348623157E308] AS i RETURN avg(i) AS x",
            0.0,
        ),
        (
            "UNWIND [1.7976931348623157E308, 1] AS i RETURN avg(i) AS x",
            8.988465674311579e307,
        ),
        (
            "UNWIND [4.9E-324, 4.9E-324] AS i RETURN avg(i) AS x",
            5e-324,
        ),
    ] {
        assert_avg(&mut c, query, expected);
    }
}

/// A finite pair whose difference overflows keeps the finite mean the
/// reference engine answers: `[1e308, 1e308, -1e308]` is
/// 3.3333333333333337E307, not -Infinity, in both signs.
#[test]
fn avg_of_huge_opposite_floats_keeps_the_finite_mean() {
    let mut c = connection();
    for (query, expected) in [
        (
            "UNWIND [1e308, 1e308, -1e308] AS x RETURN avg(x) AS a",
            3.3333333333333337e307,
        ),
        (
            "UNWIND [-1e308, -1e308, 1e308] AS x RETURN avg(x) AS a",
            -3.3333333333333337e307,
        ),
        (
            "UNWIND [1e308, -1e308, 1e308] AS x RETURN avg(x) AS a",
            3.333333333333333e307,
        ),
        ("UNWIND [1e308, 1e308] AS x RETURN avg(x) AS a", 1e308),
        (
            "UNWIND [1e307, 1e307, -1e307] AS x RETURN avg(x) AS a",
            3.333333333333334e306,
        ),
    ] {
        assert_avg(&mut c, query, expected);
    }
}

/// An all-integer sample keeps the exact divided integer sum, and a
/// mixed list follows the float recurrence.
#[test]
fn avg_of_integers_stays_exact_and_mixed_lists_follow_the_recurrence() {
    let mut c = connection();
    for (query, expected) in [
        ("UNWIND [1, 2, 4] AS i RETURN avg(i) AS x", 7.0 / 3.0),
        ("UNWIND [2, 4] AS i RETURN avg(i) AS x", 3.0),
        ("UNWIND [1, 2, 3, 4] AS i RETURN avg(i) AS x", 2.5),
        ("UNWIND [1, 2, 3.3] AS i RETURN avg(i) AS x", 2.1),
        ("UNWIND [3.3, 2, 1] AS i RETURN avg(i) AS x", 2.1),
        ("UNWIND [1, 2.5] AS i RETURN avg(i) AS x", 1.75),
        ("UNWIND [2.5, 1] AS i RETURN avg(i) AS x", 1.75),
    ] {
        assert_avg(&mut c, query, expected);
    }
}

/// Nulls skip without entering the count, and the empty sample answers
/// null.
#[test]
fn avg_skips_nulls_and_the_empty_sample_is_null() {
    let mut c = connection();
    for (query, expected) in [
        ("UNWIND [0.1, null, 0.3] AS i RETURN avg(i) AS x", 0.2),
        ("UNWIND [1, null, 3] AS i RETURN avg(i) AS x", 2.0),
    ] {
        assert_avg(&mut c, query, expected);
    }
    assert_eq!(
        scalar_one(&mut c, "UNWIND [] AS i RETURN avg(i) AS x"),
        Value::Null
    );
    assert_eq!(
        scalar_one(&mut c, "UNWIND [null] AS i RETURN avg(i) AS x"),
        Value::Null
    );
}
