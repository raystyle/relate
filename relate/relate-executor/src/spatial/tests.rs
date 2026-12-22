//! Behavior tests for `crate::spatial`: point construction, `point()`
//! SRID/CRS resolution, `point.distance`, and `point.withinBBox`.
//!
//! Ground truth: Neo4j's `PointValue`/`GeographicCalculator`/
//! `CRSCalculator` behavior (ADR-0167, LABS-169, LABS-256, LABS-711).

use relate_core::{Error, PointValue, Result, Value};

use super::{point_construct, point_distance, point_within_bbox, pythagoras};

fn point(pairs: &[(&str, Value)]) -> Result<Value> {
    point_construct(&[crate::test_support::value_map(pairs)])
}

fn srid_xyz(v: &Value) -> (i32, f64, f64, Option<f64>) {
    let Value::Point(p) = v else {
        panic!("expected point, got {v:?}")
    };
    (p.srid, p.x, p.y, p.z)
}

/// 2D WGS-84 point through the canonical constructor.
fn geo(longitude: f64, latitude: f64) -> Value {
    Value::point(PointValue::wgs84_2d(longitude, latitude))
}

fn distance_of(a: Value, b: Value) -> Value {
    point_distance(&[a, b]).unwrap()
}

#[test]
fn geographic_distance_uses_neo4j_haversine_radius() {
    // LABS-256: the openstreetmap walkthrough pair — Delacorte Musical
    // Clock to Zoo School. Neo4j returns 21.493084025393262, which is
    // the haversine with a 6_378_140 m earth radius (not the IUGG mean
    // radius 6_371_008.8 m, which yields 21.469…).
    let clock = geo(-73.9711748, 40.7681147);
    let zoo_school = geo(-73.9709581, 40.768013);
    let Value::Float(d) = distance_of(clock, zoo_school) else {
        panic!("expected float distance")
    };
    // The store rounds coordinates to 7 decimals (~11 mm), so compare
    // against the Neo4j reference with slack for that quantization.
    assert!(
        (d - 21.493084025393262).abs() < 1e-3,
        "distance {d} diverges from the Neo4j reference 21.493084025393262"
    );
}

/// The reference pair the engines answer bit-for-bit identically: a
/// well-conditioned separation (55°), so every trig call in the chain
/// rounds the same in both engines and the operation-identical formulas
/// (see `great_circle`) cannot drift. Live neo4j:2026.09.0 returns exactly
/// this value; the exact assertion guards against a rearrangement of the
/// arithmetic, which would move these bits.
#[test]
fn geographic_distance_is_bit_exact_against_the_reference_on_a_well_conditioned_pair() {
    let Value::Float(d) = distance_of(geo(0.0, 0.0), geo(12.5, 55.0)) else {
        panic!("expected float distance")
    };
    assert_eq!(d, 6227834.045164143);
}

/// Near-antipodal pairs are the one separation class where matching the
/// reference to the last bit is not achievable by any engine: the
/// `atan2(√α, √(1−α))` ending amplifies a 1-ULP difference in `sin` into
/// ~11 ULP of distance (see `great_circle`), so the last digits follow
/// the trig library.
/// The recorded reference for this pair — live neo4j:2026.09.0, whose
/// JVM's `Math.sin` returns a value 1 ULP below the correctly-rounded one
/// at the near-π/2 argument — is `19602882.494631823`, while the same
/// formula over every libm Relate targets (and over a JDK 11 JVM) returns
/// `19602882.494631864`: a 2.1e-15 relative gap. The assertion pins that
/// band, not either bit pattern; the `% 1.5` reading of the same pair
/// rides the engine-level parity test, where the Cypher modulo itself is
/// exercised.
#[test]
fn geographic_distance_far_apart_pairs_stay_within_the_reference_trig_jitter() {
    // Built through `point()` so the 190° longitude wraps to -170° at
    // construction, exactly as the reference stores it.
    let a = point(&[
        ("longitude", Value::Float(190.0)),
        ("latitude", Value::Float(0.0)),
    ])
    .unwrap();
    let b = point(&[
        ("longitude", Value::Float(12.5)),
        ("latitude", Value::Int(3)),
    ])
    .unwrap();
    let Value::Float(d) = distance_of(a, b) else {
        panic!("expected float distance")
    };
    let reference = 19602882.494631823;
    assert!(
        (d - reference).abs() <= 1e-9 * reference.abs(),
        "distance {d} diverges from the reference {reference}"
    );
}

#[test]
fn null_yields_null_and_scalars_are_syntax_errors() {
    assert_eq!(point_construct(&[Value::Null]).unwrap(), Value::Null);
    for v in [Value::String("foo".into()), Value::Int(42)] {
        let err = point_construct(&[v]).unwrap_err();
        // The detail token the TCK harness derives the kind from is kept;
        // the class is Neo4j's compile-time SyntaxError (see the module
        // doc): a non-map argument is the one point() rejection outside
        // the ArgumentError family.
        let rendered = err.to_string();
        assert!(
            rendered.contains("InvalidArgumentType: point() requires a map, node, or relationship"),
            "unexpected error: {rendered}"
        );
        assert!(matches!(err, Error::Syntax(_)), "{rendered}");
    }
}

#[test]
fn cartesian_requires_both_x_and_y() {
    let (srid, x, y, z) = srid_xyz(&point(&[("x", Value::Int(1)), ("y", Value::Int(2))]).unwrap());
    assert_eq!((srid, x, y, z), (7203, 1.0, 2.0, None));
    // z upgrades to 3D cartesian.
    let (srid, .., z) = srid_xyz(
        &point(&[
            ("x", Value::Float(1.0)),
            ("y", Value::Float(2.0)),
            ("z", Value::Float(3.0)),
        ])
        .unwrap(),
    );
    assert_eq!((srid, z), (9157, Some(3.0)));
    // height is ignored for cartesian points.
    let (srid, .., z) = srid_xyz(
        &point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("height", Value::Int(100)),
        ])
        .unwrap(),
    );
    assert_eq!((srid, z), (7203, None));
    // Partial key sets are errors.
    assert!(point(&[("x", Value::Int(1))]).is_err());
    assert!(point(&[("y", Value::Int(1))]).is_err());
    assert!(point(&[]).is_err());
}

#[test]
fn geographic_requires_both_latitude_and_longitude() {
    let (srid, x, y, z) = srid_xyz(
        &point(&[
            ("latitude", Value::Float(59.3293)),
            ("longitude", Value::Float(18.0686)),
        ])
        .unwrap(),
    );
    // longitude is x, latitude is y.
    assert_eq!((srid, x, y, z), (4326, 18.0686, 59.3293, None));
    // height gives 3D geographic.
    let (srid, .., z) = srid_xyz(
        &point(&[
            ("latitude", Value::Int(59)),
            ("longitude", Value::Int(18)),
            ("height", Value::Int(100)),
        ])
        .unwrap(),
    );
    assert_eq!((srid, z), (4979, Some(100.0)));
    // z wins over height when both are present.
    let (srid, .., z) = srid_xyz(
        &point(&[
            ("latitude", Value::Int(59)),
            ("longitude", Value::Int(18)),
            ("z", Value::Int(3)),
            ("height", Value::Int(100)),
        ])
        .unwrap(),
    );
    assert_eq!((srid, z), (4979, Some(3.0)));
    assert!(point(&[("latitude", Value::Int(59))]).is_err());
}

#[test]
fn cartesian_keys_win_over_geographic_keys() {
    // {x, y, latitude, longitude} → cartesian.
    let (srid, x, y, _) = srid_xyz(
        &point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("latitude", Value::Int(59)),
            ("longitude", Value::Int(18)),
        ])
        .unwrap(),
    );
    assert_eq!((srid, x, y), (7203, 1.0, 2.0));
    // {x, latitude, longitude} → geographic (no y, so not cartesian).
    let (srid, x, y, _) = srid_xyz(
        &point(&[
            ("x", Value::Int(1)),
            ("latitude", Value::Int(59)),
            ("longitude", Value::Int(18)),
        ])
        .unwrap(),
    );
    assert_eq!((srid, x, y), (4326, 18.0, 59.0));
}

/// Neo4j-verified key rule (one rule, `point_key_matches`): the family keys
/// `x`/`y`/`longitude`/`latitude` match exactly, while `z`, `height`, `crs`
/// and `srid` ignore ASCII case; two spellings of one key are an error.
#[test]
fn family_keys_are_exact_and_option_keys_fold_case() {
    for pairs in [
        &[("X", Value::Int(1)), ("Y", Value::Int(2))][..],
        &[("x", Value::Int(1)), ("Y", Value::Int(2))][..],
        &[("latitude", Value::Int(1)), ("LONGITUDE", Value::Int(2))][..],
    ] {
        assert!(point(pairs).is_err(), "{pairs:?}");
    }
    let (srid, x, y, z) = srid_xyz(
        &point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("Z", Value::Int(3)),
        ])
        .unwrap(),
    );
    assert_eq!((srid, x, y, z), (9157, 1.0, 2.0, Some(3.0)));
    let (srid, ..) = srid_xyz(
        &point(&[
            ("longitude", Value::Int(2)),
            ("latitude", Value::Int(1)),
            ("Height", Value::Int(3)),
        ])
        .unwrap(),
    );
    assert_eq!(srid, 4979);
    let (srid, ..) = srid_xyz(
        &point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("CRS", Value::String("wgs-84".into())),
        ])
        .unwrap(),
    );
    assert_eq!(srid, 4326);
    let (srid, ..) = srid_xyz(
        &point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("Srid", Value::Int(4326)),
        ])
        .unwrap(),
    );
    assert_eq!(srid, 4326);
    // A wrong-typed folded key is still type-checked.
    assert!(point(&[
        ("x", Value::Int(1)),
        ("y", Value::Int(2)),
        ("Srid", Value::String("a".into())),
    ])
    .is_err());
    // Two spellings of one key.
    assert!(point(&[
        ("x", Value::Int(1)),
        ("y", Value::Int(2)),
        ("Z", Value::Int(3)),
        ("z", Value::Int(4)),
    ])
    .is_err());
}

/// A null `crs`/`srid`/`z`/`height` (any spelling) nulls the point, as a
/// null coordinate does.
#[test]
fn a_null_option_key_nulls_the_point() {
    for key in ["crs", "CRS", "srid", "Srid", "z", "Z", "height", "HEIGHT"] {
        let v = point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            (key, Value::Null),
        ])
        .unwrap();
        assert!(matches!(v, Value::Null), "{key}");
    }
}

#[test]
fn extra_properties_are_ignored() {
    let (srid, x, y, _) = srid_xyz(
        &point(&[
            ("latitude", Value::Float(59.3293)),
            ("longitude", Value::Float(18.0686)),
            ("address", Value::String("5 Corrie Road".into())),
            ("postcode", Value::String("AB1 2CD".into())),
        ])
        .unwrap(),
    );
    assert_eq!((srid, x, y), (4326, 18.0686, 59.3293));
}

#[test]
fn non_numeric_coordinates_are_errors() {
    assert!(point(&[("x", Value::String("1".into())), ("y", Value::Int(2))]).is_err());
    // A null coordinate is NOT a type error: the whole point is null
    // (Neo4j: "If any argument … is null, null will be returned") — pinned
    // separately by `a_null_coordinate_makes_the_point_null`.
    assert!(point(&[
        ("latitude", Value::Int(59)),
        ("longitude", Value::Int(18)),
        ("height", Value::String("100".into())),
    ])
    .is_err());
}

#[test]
fn non_finite_coordinates_are_errors() {
    // Neo4j-verified (22N24): NaN and ±Infinity in any coordinate error.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        // Cartesian family: x, y, z.
        assert!(point(&[("x", Value::Float(bad)), ("y", Value::Int(1))]).is_err());
        assert!(point(&[("x", Value::Int(1)), ("y", Value::Float(bad))]).is_err());
        assert!(point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("z", Value::Float(bad)),
        ])
        .is_err());
        // Geographic family: longitude, latitude, z, height.
        assert!(point(&[
            ("latitude", Value::Int(59)),
            ("longitude", Value::Float(bad)),
        ])
        .is_err());
        assert!(point(&[
            ("latitude", Value::Float(bad)),
            ("longitude", Value::Int(18)),
        ])
        .is_err());
        assert!(point(&[
            ("latitude", Value::Int(59)),
            ("longitude", Value::Int(18)),
            ("z", Value::Float(bad)),
        ])
        .is_err());
        assert!(point(&[
            ("latitude", Value::Int(59)),
            ("longitude", Value::Int(18)),
            ("height", Value::Float(bad)),
        ])
        .is_err());
    }
    // The error is an InvalidArgumentValue naming the coordinate key.
    let err = point(&[("x", Value::Float(f64::NAN)), ("y", Value::Int(1))])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("InvalidArgumentValue: point() coordinate 'x' must be finite"),
        "unexpected error: {err}"
    );
}

#[test]
fn height_is_type_checked_even_when_z_wins() {
    // Neo4j-verified (22N27): height is validated eagerly, so a
    // non-numeric height errors even though a valid z takes precedence.
    let err = point(&[
        ("latitude", Value::Float(59.0)),
        ("longitude", Value::Float(18.0)),
        ("z", Value::Float(3.0)),
        ("height", Value::String("abc".into())),
    ])
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("InvalidArgumentType: point() coordinate 'height' must be a float or integer"),
        "unexpected error: {err}"
    );
}

#[test]
fn srid_must_be_a_known_integer() {
    // Float and string srids are errors (previously silently ignored).
    assert!(point(&[
        ("x", Value::Int(1)),
        ("y", Value::Int(2)),
        ("srid", Value::Float(4326.0)),
    ])
    .is_err());
    assert!(point(&[
        ("x", Value::Int(1)),
        ("y", Value::Int(2)),
        ("srid", Value::String("7203".into())),
    ])
    .is_err());
    // Unknown code.
    assert!(point(&[
        ("x", Value::Int(1)),
        ("y", Value::Int(2)),
        ("srid", Value::Int(9999)),
    ])
    .is_err());
}

/// Each case is a map whose SRID disagrees with its dimension or key
/// family; the label names the disagreement.
#[test]
fn srid_must_match_dimension_and_family() {
    let cases: [(&str, &[(&str, Value)]); 4] = [
        (
            "2D srid with z present",
            &[
                ("x", Value::Int(1)),
                ("y", Value::Int(2)),
                ("z", Value::Int(3)),
                ("srid", Value::Int(7203)),
            ],
        ),
        (
            "3D srid without z",
            &[
                ("x", Value::Int(1)),
                ("y", Value::Int(2)),
                ("srid", Value::Int(9157)),
            ],
        ),
        (
            "geographic keys with a cartesian srid",
            &[
                ("latitude", Value::Int(59)),
                ("longitude", Value::Int(18)),
                ("srid", Value::Int(7203)),
            ],
        ),
        (
            "3D geographic srid without z/height",
            &[
                ("latitude", Value::Int(59)),
                ("longitude", Value::Int(18)),
                ("srid", Value::Int(4979)),
            ],
        ),
    ];
    for (label, pairs) in cases {
        assert!(point(pairs).is_err(), "{label}");
    }
}

#[test]
fn srid_accepts_matching_dimension_and_family() {
    // Cartesian keys accept any of the four srids, dimension-checked.
    let (srid, x, y, z) = srid_xyz(
        &point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("srid", Value::Int(4326)),
        ])
        .unwrap(),
    );
    assert_eq!((srid, x, y, z), (4326, 1.0, 2.0, None));
    let (srid, ..) = srid_xyz(
        &point(&[
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("z", Value::Int(3)),
            ("srid", Value::Int(9157)),
        ])
        .unwrap(),
    );
    assert_eq!(srid, 9157);
    // Geographic keys with an explicit geographic srid.
    let (srid, ..) = srid_xyz(
        &point(&[
            ("latitude", Value::Int(59)),
            ("longitude", Value::Int(18)),
            ("srid", Value::Int(4326)),
        ])
        .unwrap(),
    );
    assert_eq!(srid, 4326);
}

#[test]
fn a_geographic_srid_applies_the_geographic_domain_to_cartesian_keys() {
    // The stored domain follows the SRID, not the key family: a geographic
    // srid wraps the longitude and enforces the latitude range even when the
    // map was written with cartesian keys — the same point its EWKT text
    // names, so `point()` and the wire decoders cannot disagree.
    let (_, x, y, _) = srid_xyz(
        &point(&[
            ("x", Value::Int(200)),
            ("y", Value::Int(60)),
            ("srid", Value::Int(4326)),
        ])
        .unwrap(),
    );
    assert_eq!((x, y), (-160.0, 60.0));
    assert!(point(&[
        ("x", Value::Int(1)),
        ("y", Value::Int(91)),
        ("srid", Value::Int(4326)),
    ])
    .is_err());
}

#[test]
fn cartesian_distance_survives_coordinates_that_overflow_when_squared() {
    // Spatial [6] @1.6: squaring 2e154 overflows; Neo4j scales first.
    let Value::Float(d) = distance_of(
        Value::point(PointValue::cartesian_2d(1.0e154, 0.0)),
        Value::point(PointValue::cartesian_2d(-1.0e154, 0.0)),
    ) else {
        panic!("expected float distance")
    };
    assert_eq!(d, 2.0e154);
    // The plain cases keep their exact answers.
    let Value::Float(d) = distance_of(
        Value::point(PointValue::cartesian_2d(0.0, 0.0)),
        Value::point(PointValue::cartesian_2d(3.0, 4.0)),
    ) else {
        panic!("expected float distance")
    };
    assert_eq!(d, 5.0);
    let Value::Float(d) = distance_of(
        Value::point(PointValue::cartesian_3d(0.0, 0.0, 0.0)),
        Value::point(PointValue::cartesian_3d(0.0, 0.0, 2.0)),
    ) else {
        panic!("expected float distance")
    };
    assert_eq!(d, 2.0);
}

#[test]
fn distance_is_null_for_dimension_and_crs_mismatches() {
    // Spatial [8] @1.4: 2D vs 3D.
    assert_eq!(
        distance_of(
            Value::point(PointValue::cartesian_2d(1.0, 2.0)),
            Value::point(PointValue::cartesian_3d(1.0, 2.0, 3.0))
        ),
        Value::Null
    );
    // Spatial [8] @1.5: WGS-84 vs cartesian.
    assert_eq!(
        distance_of(
            geo(1.0, 2.0),
            Value::point(PointValue::cartesian_2d(1.0, 2.0))
        ),
        Value::Null
    );
    // Same CRS still measures.
    assert_eq!(
        distance_of(
            Value::point(PointValue::cartesian_2d(1.0, 2.0)),
            Value::point(PointValue::cartesian_2d(1.0, 2.0))
        ),
        Value::Float(0.0)
    );
}

#[test]
fn geographic_distance_handles_extreme_heights() {
    // Spatial [7] @1.4: the height axis is orthogonal to the surface
    // distance and must not overflow.
    let Value::Float(d) = distance_of(
        Value::point(PointValue::wgs84_3d(12.0, 55.0, 1.0e308)),
        Value::point(PointValue::wgs84_3d(12.0, 55.0, 0.0)),
    ) else {
        panic!("expected float distance")
    };
    assert_eq!(d, 1.0e308);
    // Two equal extreme heights are zero apart, not NaN/Infinity.
    let Value::Float(d) = distance_of(
        Value::point(PointValue::wgs84_3d(0.0, 0.0, 1.0e308)),
        Value::point(PointValue::wgs84_3d(0.0, 0.0, 1.0e308)),
    ) else {
        panic!("expected float distance")
    };
    assert_eq!(d, 0.0);
}

#[test]
fn bbox_wraps_across_the_antimeridian() {
    // Spatial [9] @1.5: 179 → -179 wraps across ±180.
    let lo = geo(179.0, 55.66);
    let hi = geo(-179.0, 55.70);
    assert_eq!(
        point_within_bbox(&[geo(180.0, 55.66), lo.clone(), hi.clone()]).unwrap(),
        Value::Bool(true)
    );
    // A point on the non-wrapping side of the box is outside.
    assert_eq!(
        point_within_bbox(&[geo(0.0, 55.68), lo, hi]).unwrap(),
        Value::Bool(false)
    );
    // A non-wrapping box still behaves as before.
    assert_eq!(
        point_within_bbox(&[
            Value::point(PointValue::cartesian_2d(5.0, 5.0)),
            Value::point(PointValue::cartesian_2d(0.0, 0.0)),
            Value::point(PointValue::cartesian_2d(10.0, 10.0))
        ])
        .unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn bbox_is_null_for_dimension_and_crs_mismatches() {
    // Spatial [10] @1.4: 2D point against a 3D box.
    assert_eq!(
        point_within_bbox(&[
            Value::point(PointValue::cartesian_2d(1.0, 2.0)),
            Value::point(PointValue::cartesian_3d(0.0, 0.0, 0.0)),
            Value::point(PointValue::cartesian_3d(10.0, 10.0, 10.0))
        ])
        .unwrap(),
        Value::Null
    );
    // WGS-84 vs cartesian.
    assert_eq!(
        point_within_bbox(&[
            geo(1.0, 2.0),
            Value::point(PointValue::cartesian_2d(0.0, 0.0)),
            Value::point(PointValue::cartesian_2d(10.0, 10.0))
        ])
        .unwrap(),
        Value::Null
    );
    // Null arguments stay null.
    assert_eq!(
        point_within_bbox(&[
            Value::Null,
            Value::point(PointValue::cartesian_2d(0.0, 0.0)),
            Value::point(PointValue::cartesian_2d(10.0, 10.0))
        ])
        .unwrap(),
        Value::Null
    );
}

#[test]
fn pythagoras_propagates_nan_axis_differences() {
    // `f64::max` ignores NaN; Java's `Math.max` propagates it, so a NaN
    // axis difference must yield NaN instead of a fabricated zero.
    assert!(pythagoras(&[f64::NAN, 0.0], &[0.0, 0.0]).is_nan());
    assert!(pythagoras(&[1.0, f64::NAN], &[1.0, 0.0]).is_nan());
    assert!(pythagoras(&[f64::NAN, f64::NAN], &[0.0, 0.0]).is_nan());
}

#[test]
fn inconsistent_stored_dimension_is_an_error() {
    // The load surface takes the srid from `SRID=` and the coordinate arity
    // from the `POINT Z` marker without cross-checking, so a stored point
    // can claim 3D with no height. `point()` never produces this, and the
    // predicates surface it instead of answering as planar or with an
    // unconstrained height axis.
    let flat_3d = Value::point(PointValue {
        srid: 9157,
        x: 1.0,
        y: 2.0,
        z: None,
    });
    let origin = Value::point(PointValue::cartesian_3d(0.0, 0.0, 0.0));
    let corner = Value::point(PointValue::cartesian_3d(10.0, 10.0, 10.0));
    let err = point_distance(&[flat_3d.clone(), origin.clone()])
        .unwrap_err()
        .to_string();
    assert!(err.contains("InvalidPoint"), "unexpected error: {err}");
    let err = point_within_bbox(&[flat_3d, origin, corner])
        .unwrap_err()
        .to_string();
    assert!(err.contains("InvalidPoint"), "unexpected error: {err}");
    // A 2D srid carrying a height is the same violation.
    let tall_2d = Value::point(PointValue {
        srid: 7203,
        x: 1.0,
        y: 2.0,
        z: Some(3.0),
    });
    assert!(point_distance(&[tall_2d, Value::point(PointValue::cartesian_2d(0.0, 0.0))]).is_err());
}

/// Neo4j: a null in any coordinate key makes the whole point null ("If any
/// argument … is null, null will be returned") — not a type error.
#[test]
fn a_null_coordinate_makes_the_point_null() {
    use crate::test_support::value_map;
    assert_eq!(
        point_construct(&[value_map(&[("x", Value::Int(1)), ("y", Value::Null)])]).unwrap(),
        Value::Null
    );
    assert_eq!(
        point_construct(&[value_map(&[
            ("longitude", Value::Float(-5.0)),
            ("latitude", Value::Float(45.0)),
            ("height", Value::Null),
        ])])
        .unwrap(),
        Value::Null
    );
}

/// A non-point argument is not a fault: live answers null for it, as it does
/// for a null argument and for a pair whose coordinate-reference families
/// disagree (live 2026.10.1: an integer, a string, a list, a bare map and a
/// cartesian/geographic pair each return null).
#[test]
fn a_non_point_argument_yields_null_not_an_error() {
    let cartesian = |x: f64, y: f64| {
        point(&[
            ("x", Value::Float(x)),
            ("y", Value::Float(y)),
            ("crs", Value::String("cartesian".into())),
        ])
        .unwrap()
    };
    let origin = cartesian(0.0, 0.0);
    for other in [
        Value::Int(5),
        Value::String("nope".into()),
        Value::List(vec![Value::Int(1), Value::Int(2)].into()),
        geo(0.0, 0.0),
    ] {
        assert_eq!(
            distance_of(origin.clone(), other.clone()),
            Value::Null,
            "{other:?}"
        );
        assert_eq!(distance_of(other, origin.clone()), Value::Null);
    }
    // The distance itself is untouched.
    assert_eq!(distance_of(origin, cartesian(3.0, 4.0)), Value::Float(5.0));
}

/// Live Neo4j (2026.05, Cypher 25): `point.withinBBox` answers null for every
/// argument that is not a point — a string, a number, a list, a map, in any
/// of the three slots — rather than raising a type error, so a stored value
/// that cannot be a point just fails the predicate.
#[test]
fn bbox_answers_null_for_a_non_point_argument() {
    let origin = Value::point(PointValue::cartesian_2d(0.0, 0.0));
    let corner = Value::point(PointValue::cartesian_2d(2.0, 2.0));
    let inside = Value::point(PointValue::cartesian_2d(1.0, 1.0));
    let map = crate::test_support::value_map(&[("foo", Value::Int(42))]);
    let non_points = [
        Value::String("abc".into()),
        Value::Int(1),
        Value::List(vec![Value::Int(1)].into()),
        map,
    ];
    for bad in &non_points {
        for args in [
            [bad.clone(), origin.clone(), corner.clone()],
            [inside.clone(), bad.clone(), corner.clone()],
            [inside.clone(), origin.clone(), bad.clone()],
            [bad.clone(), bad.clone(), bad.clone()],
        ] {
            assert_eq!(
                point_within_bbox(&args).unwrap(),
                Value::Null,
                "withinBBox({args:?}) must be null"
            );
        }
    }
    // The control: three same-CRS points still answer a boolean.
    assert_eq!(
        point_within_bbox(&[inside, origin, corner]).unwrap(),
        Value::Bool(true)
    );
}

/// The count is part of the match: three arguments never raise, any other
/// count is the one typed refusal (the registry owns the arity; the entry
/// point never turns a wrong count into a silent null).
#[test]
fn bbox_refuses_a_wrong_argument_count() {
    let origin = Value::point(PointValue::cartesian_2d(0.0, 0.0));
    for args in [
        vec![],
        vec![origin.clone()],
        vec![origin.clone(), origin.clone()],
        vec![
            origin.clone(),
            origin.clone(),
            origin.clone(),
            origin.clone(),
        ],
    ] {
        let err = point_within_bbox(&args).unwrap_err().to_string();
        assert!(
            err.contains("point.withinBBox() requires exactly three arguments"),
            "{} args: {err}",
            args.len()
        );
    }
}

/// The geographic distance's two legs (surface, height) combine through
/// `pythagoras`, not libm `hypot`: the edge cases agree with `f64::hypot`
/// (the libm call raised the glibc floor, REL8-3444).
#[test]
fn the_leg_combination_agrees_with_hypot_on_the_edge_cases() {
    let combine = |x: f64, y: f64| pythagoras(&[x, y], &[0.0, 0.0]);
    assert_eq!(combine(0.0, 0.0), 0.0);
    assert_eq!(combine(3.0, 4.0), 5.0);
    assert_eq!(combine(-3.0, 4.0), 5.0);
    assert_eq!(combine(f64::INFINITY, 1.0), f64::INFINITY);
    assert_eq!(combine(1.0, f64::NEG_INFINITY), f64::INFINITY);
    assert!(combine(f64::NAN, 1.0).is_nan());
    assert!(combine(1.0, f64::NAN).is_nan());
    // Subnormal legs neither flush to zero nor lose the larger leg.
    let tiny = f64::MIN_POSITIVE / 4.0;
    assert_eq!(combine(tiny, 0.0), tiny);
    assert!(combine(tiny, tiny) > tiny);
    // Extreme legs do not overflow the intermediate squares.
    assert_eq!(combine(1.0e308, 0.0), 1.0e308);
    assert!(combine(1.0e308, 1.0e308).is_finite());
}

proptest::proptest! {
    /// Over ordinary operands the leg combination is within a few ulps of
    /// the plain `sqrt(x² + y²)` — it never drifts the printed distance by more than the
    /// last digits.
    #[test]
    fn the_leg_combination_stays_within_a_few_ulps_of_the_plain_sqrt(
        x in -1.0e9f64..1.0e9,
        y in -1.0e9f64..1.0e9,
    ) {
        let got = pythagoras(&[x, y], &[0.0, 0.0]);
        // The plain sqrt of the sum of squares: exact enough in this range
        // (no overflow), and free of the libm `hypot` symbol the geographic
        // distance avoids.
        let want = (x * x + y * y).sqrt();
        let ulp = want.next_up() - want;
        proptest::prop_assert!((got - want).abs() <= 4.0 * ulp, "{x} {y}: {got} vs {want}");
    }
}
