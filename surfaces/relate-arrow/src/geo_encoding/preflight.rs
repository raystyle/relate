use arrow::error::ArrowError;
use relate_model::value::PointValue;
use relate_model::{CypherValue, GeometryValue};

use super::{geometry_to_wkb, point_to_wkb, MAX_GEOMETRY_DEPTH};

pub(crate) enum NativeSpatialCell<'a> {
    Point(&'a PointValue),
    Geometry(&'a GeometryValue),
}

impl NativeSpatialCell<'_> {
    pub(crate) fn srid(&self) -> i32 {
        match self {
            Self::Point(p) => p.srid,
            Self::Geometry(g) => g.srid(),
        }
    }

    pub(crate) fn to_wkb(&self) -> Vec<u8> {
        match self {
            Self::Point(p) => point_to_wkb(p),
            Self::Geometry(g) => geometry_to_wkb(g),
        }
    }
}

pub(crate) fn native_spatial_cell(v: &CypherValue) -> Result<NativeSpatialCell<'_>, &'static str> {
    match v {
        CypherValue::Point(p) if p.z.is_none() => Ok(NativeSpatialCell::Point(p)),
        CypherValue::Geometry(g) => Ok(NativeSpatialCell::Geometry(g)),
        _ => Err("expected 2D Point or Geometry cell"),
    }
}

pub(crate) fn conflicting_srid_err(col: &str, first: i32, other: i32) -> ArrowError {
    ArrowError::InvalidArgumentError(format!(
        "column '{col}' has conflicting spatial SRIDs {first} and {other}"
    ))
}

pub(crate) fn validate_spatial_value(
    value: Option<&CypherValue>,
    field_srid: i32,
    col: &str,
    row: usize,
) -> Result<(), ArrowError> {
    let Some(value) = value.filter(|v| !matches!(v, CypherValue::Null)) else {
        return Ok(());
    };
    let cell = native_spatial_cell(value).map_err(|msg| crate::row_err_at(col, row, msg))?;
    check_top_srid(cell.srid(), field_srid, col)?;
    match cell {
        NativeSpatialCell::Point(p) => check_finite_coordinate(&[p.x, p.y], col, row, "$"),
        NativeSpatialCell::Geometry(geometry) => visit_geometry(
            geometry,
            "",
            1,
            &mut |member_path, depth, member_srid| {
                check_wkb_member_depth(col, row, member_path, depth)?;
                if let Some((parent_srid, child_srid)) = member_srid {
                    if child_srid != field_srid {
                        return Err(crate::row_err_at(
                            col,
                            row,
                            format!("collection member {member_path} has SRID {child_srid}, conflicting with parent SRID {parent_srid} and field SRID {field_srid}"),
                        ));
                    }
                }
                Ok(())
            },
            &mut |coord_path, coord| check_finite_coordinate(coord, col, row, coord_path),
        ),
    }
}

fn check_top_srid(srid: i32, field_srid: i32, col: &str) -> Result<(), ArrowError> {
    if srid != field_srid {
        return Err(conflicting_srid_err(col, field_srid, srid));
    }
    Ok(())
}

fn check_wkb_member_depth(
    col: &str,
    row: usize,
    path: &str,
    depth: usize,
) -> Result<(), ArrowError> {
    if depth > MAX_GEOMETRY_DEPTH {
        return Err(crate::row_err_at(
            col,
            row,
            format!("geometry member {path} WKB depth {depth} exceeds {MAX_GEOMETRY_DEPTH}"),
        ));
    }
    Ok(())
}

fn check_finite_coordinate(
    coord: &[f64; 2],
    col: &str,
    row: usize,
    path: &str,
) -> Result<(), ArrowError> {
    for (axis, value) in [("x", coord[0]), ("y", coord[1])] {
        if !value.is_finite() {
            return Err(crate::row_err_at(
                col,
                row,
                format!("coordinate {path} {axis} must be finite"),
            ));
        }
    }
    Ok(())
}

fn visit_coords(
    coords: &[[f64; 2]],
    prefix: &str,
    on_coord: &mut impl FnMut(&str, &[f64; 2]) -> Result<(), ArrowError>,
) -> Result<(), ArrowError> {
    for (index, coord) in coords.iter().enumerate() {
        on_coord(&format!("{prefix}[{index}]"), coord)?;
    }
    Ok(())
}

fn visit_rings(
    rings: &[Vec<[f64; 2]>],
    prefix: &str,
    on_coord: &mut impl FnMut(&str, &[f64; 2]) -> Result<(), ArrowError>,
) -> Result<(), ArrowError> {
    for (ring_index, ring) in rings.iter().enumerate() {
        visit_coords(ring, &format!("{prefix}[{ring_index}]"), on_coord)?;
    }
    Ok(())
}

fn visit_geometry(
    geometry: &GeometryValue,
    path: &str,
    depth: usize,
    on_member: &mut impl FnMut(&str, usize, Option<(i32, i32)>) -> Result<(), ArrowError>,
    on_coord: &mut impl FnMut(&str, &[f64; 2]) -> Result<(), ArrowError>,
) -> Result<(), ArrowError> {
    match geometry {
        GeometryValue::LineString { coordinates, .. } => visit_coords(coordinates, path, on_coord),
        GeometryValue::Polygon { rings, .. } => visit_rings(rings, path, on_coord),
        GeometryValue::GeometryCollection { geometries, srid } => {
            for (index, child) in geometries.iter().enumerate() {
                let member_path = format!("{path}[{index}]");
                on_member(&member_path, depth + 1, Some((*srid, child.srid())))?;
                visit_geometry(child, &member_path, depth + 1, on_member, on_coord)?;
            }
            Ok(())
        }
        GeometryValue::MultiPoint { points, .. } => {
            for (index, coord) in points.iter().enumerate() {
                let member_path = format!("{path}[{index}]");
                on_member(&member_path, depth + 1, None)?;
                on_coord(&member_path, coord)?;
            }
            Ok(())
        }
        GeometryValue::MultiLineString { lines, .. } => {
            for (line_index, line) in lines.iter().enumerate() {
                let member_path = format!("{path}[{line_index}]");
                on_member(&member_path, depth + 1, None)?;
                visit_coords(line, &member_path, on_coord)?;
            }
            Ok(())
        }
        GeometryValue::MultiPolygon { polygons, .. } => {
            for (polygon_index, polygon) in polygons.iter().enumerate() {
                let member_path = format!("{path}[{polygon_index}]");
                on_member(&member_path, depth + 1, None)?;
                visit_rings(polygon, &member_path, on_coord)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{collection, wrap_in_collections};

    #[test]
    fn accepts_absent_and_null_and_rejects_non_spatial_values() {
        assert!(validate_spatial_value(None, 7203, "g", 0).is_ok());
        assert!(validate_spatial_value(Some(&CypherValue::Null), 7203, "g", 0).is_ok());
        for bad in [
            CypherValue::Int(1),
            CypherValue::Point(PointValue::cartesian_3d(1.0, 2.0, 3.0)),
        ] {
            let err = validate_spatial_value(Some(&bad), 7203, "g", 2).unwrap_err();
            assert!(matches!(err, ArrowError::InvalidArgumentError(_)));
            assert!(err.to_string().contains("column 'g' row 2"), "{err}");
        }
    }

    #[test]
    fn rejects_conflicting_top_and_nested_srids() {
        let wgs = CypherValue::Point(PointValue::wgs84_2d(1.0, 2.0));
        let err = validate_spatial_value(Some(&wgs), 7203, "g", 1).unwrap_err();
        assert!(
            err.to_string().contains("conflicting spatial SRIDs"),
            "{err}"
        );

        let nested = CypherValue::Geometry(collection(vec![collection(vec![], 7203)], 4326));
        let err = validate_spatial_value(Some(&nested), 4326, "g", 0).unwrap_err();
        assert!(err.to_string().contains("SRID 7203"), "{err}");
        assert!(err.to_string().contains("field SRID 4326"), "{err}");
    }

    #[test]
    fn checks_depth_bound_and_finite_coordinates() {
        let ok = CypherValue::Geometry(wrap_in_collections(
            collection(vec![], 4326),
            MAX_GEOMETRY_DEPTH - 1,
        ));
        assert!(validate_spatial_value(Some(&ok), 4326, "g", 0).is_ok());

        let too_deep = CypherValue::Geometry(wrap_in_collections(
            collection(vec![], 4326),
            MAX_GEOMETRY_DEPTH,
        ));
        let err = validate_spatial_value(Some(&too_deep), 4326, "g", 0).unwrap_err();
        assert!(err.to_string().contains("WKB depth 65"), "{err}");

        let nan_point = CypherValue::Point(PointValue {
            srid: 7203,
            x: f64::NAN,
            y: 1.0,
            z: None,
        });
        let err = validate_spatial_value(Some(&nan_point), 7203, "g", 0).unwrap_err();
        assert!(err.to_string().contains("must be finite"), "{err}");
    }
}
