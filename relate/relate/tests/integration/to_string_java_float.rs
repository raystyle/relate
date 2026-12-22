//! ADR-0759: `toString()` of a FLOAT, and of a point's coordinates, is
//! Java's `Double.toString` text — Neo4j's — scientific for
//! `|d| >= 10^7` or `|d| < 10^-3`, plain decimal between. A bare float
//! value keeps its plain display form. String interpolation (ADR-0936)
//! renders a float and a point exactly as `toString()` does.

use crate::common;

use common::fixtures::connection;
use common::rows::{scalar_one, text};
use common::values::strings;
use relate::Value;

#[test]
fn to_string_of_a_float_outside_the_plain_range_is_scientific() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN toString(1.0E10) AS s", "1.0E10"),
        ("RETURN toString(1.0E-4) AS s", "1.0E-4"),
        ("RETURN toString(12345678.5) AS s", "1.23456785E7"),
        ("RETURN toString(-12345678.5) AS s", "-1.23456785E7"),
        ("RETURN toStringOrNull(1.0E10) AS s", "1.0E10"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

#[test]
fn to_string_of_a_point_renders_java_coordinates() {
    let mut c = connection();
    assert_eq!(
        text(&mut c, "RETURN toString(point({x: 1.0E10, y: 3.0})) AS s"),
        "point({x: 1.0E10, y: 3.0, crs: 'cartesian'})"
    );
}

#[test]
fn to_string_of_a_float_inside_the_plain_range_is_unchanged() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN toString(1.0E6) AS s", "1000000.0"),
        ("RETURN toString(0.001) AS s", "0.001"),
        ("RETURN toString(3.25) AS s", "3.25"),
        ("RETURN toString(11.5) AS s", "11.5"),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

#[test]
fn to_string_list_elements_follow_and_a_bare_float_keeps_its_value() {
    let mut c = connection();
    assert_eq!(
        scalar_one(&mut c, "RETURN toStringList([1.0E10, 0.5]) AS s"),
        strings(&["1.0E10", "0.5"])
    );
    assert_eq!(
        scalar_one(&mut c, "RETURN 1.0E10 AS f"),
        Value::Float(1.0e10)
    );
}

#[test]
fn string_interpolation_renders_floats_and_points_as_to_string_does() {
    let mut c = connection();
    for (query, expected) in [
        ("RETURN s\"{1.0E7}\" AS s", "1.0E7"),
        ("RETURN s\"{1.0E20}\" AS s", "1.0E20"),
        ("RETURN s\"{1.0E-5}\" AS s", "1.0E-5"),
        ("RETURN s\"{-1.0E7}\" AS s", "-1.0E7"),
        ("RETURN s\"{9999999.0}\" AS s", "9999999.0"),
        ("RETURN s\"{0.001}\" AS s", "0.001"),
        ("RETURN s\"x={2.5E-4}!\" AS s", "x=2.5E-4!"),
        (
            "RETURN s\"{point({x: 1.0, y: 1.0E20})}\" AS s",
            "point({x: 1.0, y: 1.0E20, crs: 'cartesian'})",
        ),
        (
            "RETURN s\"{point({x: 1.0, y: 2.0, z: 1.0E-5})}\" AS s",
            "point({x: 1.0, y: 2.0, z: 1.0E-5, crs: 'cartesian-3d'})",
        ),
        (
            "RETURN s\"{point({longitude: 1.0E-5, latitude: 2.0, height: 1.0E7})}\" AS s",
            "point({x: 1.0E-5, y: 2.0, z: 1.0E7, crs: 'wgs-84-3d'})",
        ),
    ] {
        assert_eq!(text(&mut c, query), expected, "{query}");
    }
}

#[test]
fn string_concatenation_keeps_the_display_form_of_a_float() {
    let mut c = connection();
    assert_eq!(text(&mut c, "RETURN '' + 1.0E10 AS s"), "10000000000.0");
}
