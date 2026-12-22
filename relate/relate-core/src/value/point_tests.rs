//! Point tests for the value layer's point vocabulary (`value/point.rs`):
//! the component accessor — the axis vocabulary, the unknown-component
//! rejection, live Neo4j's per-point availability rule — and the point text
//! shape with its two coordinate renderers (the display form's `float_text`,
//! `toString()`'s Java form, ADR-0759). Split from `value/tests.rs` for the
//! file-size rule (the `depth_tests.rs` convention).

use super::*;
use crate::Error;

/// C7: the point accessor answers the same typed `no such component`
/// rejection as the temporal accessor (never a silently null read), and both
/// coordinate spellings of one axis read the same coordinate — the shared
/// axis vocabulary beside `PointValue`.
#[test]
fn point_component_reads_axis_aliases_and_rejects_unknown_keys() {
    let p = PointValue::wgs84_3d(-73.9857, 40.7484, 8.0);
    assert_eq!(point_component(&p, "x").unwrap(), Value::Float(-73.9857));
    assert_eq!(
        point_component(&p, "longitude").unwrap(),
        Value::Float(-73.9857)
    );
    assert_eq!(point_component(&p, "y").unwrap(), Value::Float(40.7484));
    assert_eq!(
        point_component(&p, "latitude").unwrap(),
        Value::Float(40.7484)
    );
    assert_eq!(point_component(&p, "z").unwrap(), Value::Float(8.0));
    assert_eq!(point_component(&p, "height").unwrap(), Value::Float(8.0));
    assert_eq!(
        point_component(&p, "crs").unwrap(),
        Value::String("wgs-84-3d".into())
    );
    assert_eq!(point_component(&p, "srid").unwrap(), Value::Int(4979));
    // 22G03: an unknown component is an invalid-argument rejection.
    assert_eq!(
        point_component(&p, "foo").unwrap_err(),
        Error::argument_error("no such component 'foo' on a point value")
    );
}

/// Live Neo4j 2026.10.1's availability rule (probed 2026-11-11): a
/// cartesian point exposes only the cartesian spellings, a geographic point
/// accepts both spellings of each axis, and the third axis exists only on a
/// 3D point. An unavailable spelling is an `ArgumentError` rejection, never
/// a null read.
#[test]
fn point_component_rejects_spellings_the_point_does_not_have() {
    let cart2d = PointValue::cartesian_2d(1.0, 2.0);
    // Geographic spellings on a cartesian point: the `ArgumentError` class
    // the doc names, not just any error.
    for key in ["longitude", "latitude", "height"] {
        assert!(
            matches!(point_component(&cart2d, key), Err(Error::ArgumentError(_))),
            "cartesian 2D / {key}"
        );
    }
    // The third axis on a 2D point.
    assert!(matches!(
        point_component(&cart2d, "z"),
        Err(Error::ArgumentError(_))
    ));
    assert_eq!(point_component(&cart2d, "x").unwrap(), Value::Float(1.0));
    assert_eq!(point_component(&cart2d, "y").unwrap(), Value::Float(2.0));

    let cart3d = PointValue::cartesian_3d(1.0, 2.0, 3.0);
    assert_eq!(point_component(&cart3d, "z").unwrap(), Value::Float(3.0));
    assert!(matches!(
        point_component(&cart3d, "latitude"),
        Err(Error::ArgumentError(_))
    ));

    // A geographic point accepts both spellings of a present axis.
    let geo2d = PointValue::wgs84_2d(1.0, 2.0);
    assert_eq!(point_component(&geo2d, "x").unwrap(), Value::Float(1.0));
    assert_eq!(
        point_component(&geo2d, "longitude").unwrap(),
        Value::Float(1.0)
    );
    assert_eq!(
        point_component(&geo2d, "latitude").unwrap(),
        Value::Float(2.0)
    );
    for key in ["z", "height"] {
        assert!(
            matches!(point_component(&geo2d, key), Err(Error::ArgumentError(_))),
            "geographic 2D / {key}"
        );
    }

    let geo3d = PointValue::wgs84_3d(1.0, 2.0, 3.0);
    assert_eq!(point_component(&geo3d, "z").unwrap(), Value::Float(3.0));
    assert_eq!(
        point_component(&geo3d, "height").unwrap(),
        Value::Float(3.0)
    );
}

/// ADR-0759: `toString()`'s point text renders each coordinate in the Java
/// `Double.toString` form, while the display form keeps `float_text`'s
/// plain decimal — one shape, two coordinate renderers.
#[test]
fn point_to_string_text_renders_java_coordinates_and_display_stays_plain() {
    let p = PointValue::cartesian_2d(1.0e10, 3.0);
    assert_eq!(
        point_to_string_text(&p),
        "point({x: 1.0E10, y: 3.0, crs: 'cartesian'})"
    );
    assert_eq!(
        Value::point(p).to_display_string(),
        "point({x: 10000000000.0, y: 3.0, crs: 'cartesian'})"
    );
    assert_eq!(
        point_to_string_text(&PointValue::wgs84_3d(1.0e-5, 2.5, 12_345_678.5)),
        "point({x: 1.0E-5, y: 2.5, z: 1.23456785E7, crs: 'wgs-84-3d'})"
    );
}

/// The point text shape's two CRS arms over both dimensionalities: a
/// srid/dimensionality pair outside the four `point()` codes renders its
/// srid spelling, never a claimed CRS.
#[test]
fn point_text_spells_the_srid_when_no_crs_names_the_pair() {
    let undeclared_2d = PointValue {
        srid: 4979,
        x: 1.0,
        y: 2.0,
        z: None,
    };
    assert_eq!(
        Value::point(undeclared_2d).to_display_string(),
        "point({srid: 4979, x: 1.0, y: 2.0})"
    );
    let undeclared_3d = PointValue {
        srid: 7203,
        x: 1.0,
        y: 2.0,
        z: Some(1.0e10),
    };
    assert_eq!(
        point_to_string_text(&undeclared_3d),
        "point({srid: 7203, x: 1.0, y: 2.0, z: 1.0E10})"
    );
    assert_eq!(
        Value::point(PointValue::cartesian_3d(1.0, 2.0, 3.0)).to_display_string(),
        "point({x: 1.0, y: 2.0, z: 3.0, crs: 'cartesian-3d'})"
    );
}

/// The accessor and the text form read one frame decision
/// (`PointValue::frame`): a srid/dimensionality pair no CRS names — only a
/// decoder builds one; `point()` cannot, so Neo4j never shows one — has
/// its `srid` but no `crs` component, the way its text spells `srid: N`
/// rather than a CRS. The `crs` read is the "not available" rejection,
/// never a name fabricated from the srid table.
#[test]
fn point_component_crs_follows_the_frame_the_text_prints() {
    let wrong_dimension = PointValue {
        srid: 7203,
        x: 1.0,
        y: 2.0,
        z: Some(3.0),
    };
    assert_eq!(
        point_component(&wrong_dimension, "crs").unwrap_err(),
        Error::argument_error("Field: crs is not available on a point value")
    );
    assert_eq!(
        point_component(&wrong_dimension, "srid").unwrap(),
        Value::Int(7203)
    );
    assert_eq!(
        Value::point(wrong_dimension).to_display_string(),
        "point({srid: 7203, x: 1.0, y: 2.0, z: 3.0})"
    );
    assert_eq!(
        point_component(&PointValue::cartesian_2d(1.0, 2.0), "CRS").unwrap(),
        Value::String("cartesian".into())
    );
}
