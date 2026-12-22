//! `point.distance` parity boundaries for WGS-84 pairs, through the full
//! engine (construction, longitude wrap, the distance core, and the `%`
//! remainder the published repro reads). The bit-level dissection of the
//! two boundaries lives beside the distance core, in the executor's
//! spatial tests; this file pins what a query caller sees.

use crate::common;

use common::fixtures::connection;
use common::rows::scalar_one;
use relate::Value;

/// The reference pair the engines answer bit-for-bit identically
/// (well-conditioned separation; live neo4j:2026.09.0 returns exactly this
/// value). Exact on purpose: a rearrangement of the distance arithmetic
/// moves these bits.
#[test]
fn point_distance_is_bit_exact_against_the_reference_on_a_well_conditioned_pair() {
    let mut c = connection();
    assert_eq!(
        scalar_one(
            &mut c,
            "RETURN point.distance(point({longitude: 0.0, latitude: 0.0}), \
             point({longitude: 12.5, latitude: 55.0})) AS d",
        ),
        Value::Float(6227834.045164143)
    );
}

/// The near-antipodal repro: a 1-ULP `sin` difference between the trig
/// libraries is amplified into ~11 ULP of distance by the `atan2` ending,
/// so the last digits follow the trig library, not the formula. The
/// reference value (live neo4j:2026.09.0, whose JVM's `Math.sin` is 1 ULP
/// below the correctly-rounded one at the near-π/2 argument) and
/// Relate's (every libm it targets) differ by 2.1e-15 relative; the
/// assertions pin that band, not either bit pattern.
#[test]
fn point_distance_far_apart_pairs_stay_within_the_reference_trig_jitter() {
    let mut c = connection();
    let Value::Float(d) = scalar_one(
        &mut c,
        "RETURN point.distance(point({longitude: 190.0, latitude: 0.0}), \
         point({longitude: 12.5, latitude: 3})) AS d",
    ) else {
        panic!("expected float distance")
    };
    let reference = 19602882.494631823;
    assert!(
        (d - reference).abs() <= 1e-9 * reference.abs(),
        "distance {d} diverges from the reference {reference}"
    );
    // The published repro's exact shape: the remainder is exact, so it
    // carries the same gap (4.1e-8 absolute); 1e-7 covers one further
    // ULP of `sin` in either direction.
    let Value::Float(remainder) = scalar_one(
        &mut c,
        "RETURN point.distance(point({longitude: 190.0, latitude: 0.0}), \
         point({longitude: 12.5, latitude: 3})) % 1.5 AS c",
    ) else {
        panic!("expected float remainder")
    };
    assert!(
        (remainder - 0.4946318231523037).abs() <= 1e-7,
        "remainder {remainder} diverges from the reference 0.4946318231523037"
    );
}
