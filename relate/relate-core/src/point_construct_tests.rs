//! The point construction core's pin tests: the column-default CRS rules
//! the importer relies on, and the one-table `Srid::ALL` guard.

use super::*;

fn map(pairs: &[(&str, Value)]) -> ValueMap {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

fn built(pairs: &[(&str, Value)], default: Option<Srid>) -> Result<Value> {
    point_from_map(&map(pairs), default)
}

fn srid_of(v: &Value) -> i32 {
    match v {
        Value::Point(p) => p.srid,
        other => panic!("not a point: {other:?}"),
    }
}

/// `Srid::ALL` is the one table the code lookups and both expected-list
/// messages derive from, and a fixed-size array cannot notice a new
/// variant. The match below must name every variant, so an addition fails
/// to compile here instead of silently shrinking the accepted domain.
#[test]
fn srid_all_lists_every_variant() {
    let named: Vec<Srid> = [
        Srid::Wgs84_2D,
        Srid::Wgs84_3D,
        Srid::Cartesian2D,
        Srid::Cartesian3D,
    ]
    .into_iter()
    .map(|srid| match srid {
        Srid::Wgs84_2D | Srid::Wgs84_3D | Srid::Cartesian2D | Srid::Cartesian3D => srid,
    })
    .collect();
    assert_eq!(named, Srid::ALL.to_vec());
}

#[test]
fn a_default_crs_applies_when_the_map_names_none() {
    let xy = [("x", Value::Float(1.0)), ("y", Value::Float(2.0))];
    assert_eq!(srid_of(&built(&xy, None).unwrap()), 7203);
    assert_eq!(srid_of(&built(&xy, Some(Srid::Cartesian2D)).unwrap()), 7203);
    let geo = [
        ("longitude", Value::Float(1.0)),
        ("latitude", Value::Float(2.0)),
    ];
    assert_eq!(srid_of(&built(&geo, Some(Srid::Wgs84_2D)).unwrap()), 4326);
    let geo3 = [
        ("longitude", Value::Float(1.0)),
        ("latitude", Value::Float(2.0)),
        ("height", Value::Float(3.0)),
    ];
    assert_eq!(srid_of(&built(&geo3, Some(Srid::Wgs84_3D)).unwrap()), 4979);
}

#[test]
fn a_cell_crs_wins_over_the_default() {
    let cell = [
        ("x", Value::Float(1.0)),
        ("y", Value::Float(2.0)),
        ("crs", Value::String("cartesian".into())),
    ];
    assert_eq!(srid_of(&built(&cell, Some(Srid::Wgs84_2D)).unwrap()), 7203);
}

#[test]
fn a_cell_srid_beside_a_default_is_an_error_and_alone_is_read() {
    let cell = [
        ("x", Value::Float(1.0)),
        ("y", Value::Float(2.0)),
        ("srid", Value::Int(7203)),
    ];
    let err = built(&cell, Some(Srid::Cartesian2D)).unwrap_err();
    assert!(err.to_string().contains("cannot specify both CRS and SRID"));
    assert_eq!(srid_of(&built(&cell, None).unwrap()), 7203);
}

#[test]
fn a_default_whose_dimension_disagrees_is_the_dimension_error() {
    let flat_default_with_z = [
        ("x", Value::Float(1.0)),
        ("y", Value::Float(2.0)),
        ("z", Value::Float(3.0)),
    ];
    let err = built(&flat_default_with_z, Some(Srid::Cartesian2D)).unwrap_err();
    assert!(err
        .to_string()
        .contains("does not match the coordinate dimension"));
    let flat = [("x", Value::Float(1.0)), ("y", Value::Float(2.0))];
    let err = built(&flat, Some(Srid::Cartesian3D)).unwrap_err();
    assert!(err
        .to_string()
        .contains("does not match the coordinate dimension"));
}

#[test]
fn a_geographic_cell_under_a_cartesian_default_is_refused() {
    let geo = [
        ("longitude", Value::Float(1.0)),
        ("latitude", Value::Float(2.0)),
    ];
    assert!(built(&geo, Some(Srid::Cartesian2D)).is_err());
}
