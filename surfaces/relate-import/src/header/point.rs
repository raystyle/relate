//! The `point` header type and its cell coercion (ADR-0972): the declared
//! type with its optional default CRS (`point{crs:wgs-84}`), the recognizer of
//! its spelling, and the Cypher map-literal cells that become `POINT` values
//! through the one construction core, [`relate_core::point_from_map`].

use std::sync::Arc;

use relate_core::{point_from_map, Srid, Value};

use super::map_literal::{parse_map, split_elements};

/// A parsed point type: the column's default CRS when the header declared
/// one. The default applies to cells naming neither `crs` nor `srid`; it is
/// not a constraint on the column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointSpec {
    pub default_crs: Option<Srid>,
}

impl PointSpec {
    /// The header grammar, as every message spells it.
    pub(super) const SYNTAX: &'static str = "point{crs:wgs-84}";

    /// The admitted CRS names, from the construction core's one table.
    fn crs_names() -> String {
        Srid::ALL
            .iter()
            .map(|srid| srid.name())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The point header's rules in one sentence, shared with the CLI help
    /// through [`point_header_help`].
    fn usage() -> String {
        format!(
            "write point or {} where crs is one of {} (optional default for cells that name no CRS)",
            Self::SYNTAX,
            Self::crs_names()
        )
    }

    /// Parse `point` or `point{crs:wgs-84}` (the value bare or single-quoted,
    /// case-insensitive, spaces allowed). The only key is `crs`.
    pub(super) fn parse(token: &str) -> Result<Self, String> {
        let usage = Self::usage();
        let rest = point_rest(token).ok_or_else(|| format!("not a point type; {usage}"))?;
        if rest.is_empty() {
            return Ok(Self { default_crs: None });
        }
        let body = rest
            .strip_prefix('{')
            .and_then(|r| r.strip_suffix('}'))
            .ok_or_else(|| format!("a point type's options need braces; {usage}"))?;
        let mut default_crs = None;
        for entry in body.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let (key, value) = entry
                .split_once(':')
                .ok_or_else(|| format!("'{entry}' is not key:value; {usage}"))?;
            if !key.trim().eq_ignore_ascii_case("crs") {
                return Err(format!("unknown point key '{}'; {usage}", key.trim()));
            }
            if default_crs.is_some() {
                return Err("crs is given twice".to_string());
            }
            let value = value.trim();
            let name = value
                .strip_prefix('\'')
                .and_then(|v| v.strip_suffix('\''))
                .unwrap_or(value);
            default_crs = Some(
                Srid::from_name(name)
                    .map_err(|_| format!("'{name}' is not a point CRS; {usage}"))?,
            );
        }
        match default_crs {
            Some(_) => Ok(Self { default_crs }),
            None => Err(format!("a point type with braces needs crs; {usage}")),
        }
    }

    /// The header spelling as written: the bare `point`, or with its default.
    pub(super) fn label(self) -> String {
        match self.default_crs {
            Some(srid) => format!("point{{crs:{}}}", srid.name()),
            None => "point".to_string(),
        }
    }
}

/// The point header's rules in one sentence — the syntax and the admitted CRS
/// names, derived from the construction core's one table. The CLI help reads
/// it, so a renamed CRS moves the prose with it.
pub fn point_header_help() -> String {
    format!(
        "{} sets a default CRS for cells that name none ({})",
        PointSpec::SYNTAX,
        PointSpec::crs_names()
    )
}

/// What follows the `point` head of a type token, trimmed (empty for the bare
/// type), or `None` when the token is not a point spelling. The one
/// recognizer: the case-insensitive head is matched on a char boundary, and
/// the head must end the token or meet its brace, so `pointer` is no point.
fn point_rest(token: &str) -> Option<&str> {
    let t = token.trim();
    t.get(..5)?.eq_ignore_ascii_case("point").then_some(())?;
    let rest = t[5..].trim_start();
    (rest.is_empty() || rest.starts_with('{')).then_some(rest)
}

/// Whether a type token spells a point.
pub(super) fn is_point_token(token: &str) -> bool {
    point_rest(token).is_some()
}

/// A CSV cell's map literal as a `POINT` value.
pub(super) fn from_text(spec: PointSpec, text: &str) -> Result<Value, String> {
    let invalid =
        |reason: &dyn std::fmt::Display| format!("'{text}' is not a valid point: {reason}");
    let map = parse_map(text).map_err(|e| invalid(&e))?;
    match point_from_map(&map, spec.default_crs) {
        Ok(Value::Null) => Err(invalid(&"a null coordinate")),
        Ok(point) => Ok(point),
        Err(e) => Err(invalid(&e)),
    }
}

/// A CSV cell of `;`-separated map literals as a `LIST<POINT>` value. A
/// separator inside braces or a quoted name is not a delimiter.
pub(super) fn array_from_text(spec: PointSpec, text: &str) -> Result<Value, String> {
    let items = split_elements(text)
        .into_iter()
        .map(|part| from_text(spec, part.trim()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::List(Arc::new(items)))
}

#[cfg(test)]
mod tests {
    use relate_core::PointValue;

    use super::*;
    use crate::header::coerce::coerce;
    use crate::header::{parse_column, Cell, Column, PropSpec};

    fn spec(default: Option<Srid>) -> PointSpec {
        PointSpec {
            default_crs: default,
        }
    }

    fn point(text: &str, default: Option<Srid>) -> Result<PointValue, String> {
        match from_text(spec(default), text)? {
            Value::Point(p) => Ok((*p).clone()),
            other => panic!("not a point: {other:?}"),
        }
    }

    #[test]
    fn plain_cells_build_2d_and_3d_points_in_either_key_family() {
        let p = point("{x: 1.5, y: 2}", None).unwrap();
        assert_eq!((p.srid, p.x, p.y, p.z), (7203, 1.5, 2.0, None));
        let p = point("{x: 1, y: 2, z: 3}", None).unwrap();
        assert_eq!((p.srid, p.z), (9157, Some(3.0)));
        let p = point("{longitude: 12.5, latitude: 55.5}", None).unwrap();
        assert_eq!((p.srid, p.x, p.y), (4326, 12.5, 55.5));
        let p = point("{ longitude: 1, latitude: 2, height: 3 }", None).unwrap();
        assert_eq!((p.srid, p.z), (4979, Some(3.0)));
    }

    #[test]
    fn the_header_default_applies_unless_the_cell_names_a_crs() {
        // Cartesian keys read under a geographic default, as under a
        // geographic `srid` in `point()`.
        let p = point("{x: 1, y: 2}", Some(Srid::Wgs84_2D)).unwrap();
        assert_eq!(p.srid, 4326);
        let p = point("{longitude: 1, latitude: 2}", Some(Srid::Wgs84_2D)).unwrap();
        assert_eq!(p.srid, 4326);
        let p = point("{x: 1, y: 2, crs: 'cartesian'}", Some(Srid::Wgs84_2D)).unwrap();
        assert_eq!(p.srid, 7203);
        let p = point("{x: 1, y: 2, srid: 9157, z: 3}", None).unwrap();
        assert_eq!(p.srid, 9157);
    }

    #[test]
    fn a_cell_srid_beside_a_header_default_is_refused() {
        let err = point("{x: 1, y: 2, srid: 7203}", Some(Srid::Cartesian2D)).unwrap_err();
        assert!(err.contains("cannot specify both CRS and SRID"), "{err}");
    }

    #[test]
    fn a_default_of_the_wrong_dimension_is_refused_not_coerced() {
        let err = point("{x: 1, y: 2, z: 3}", Some(Srid::Cartesian2D)).unwrap_err();
        assert!(err.contains("coordinate dimension"), "{err}");
        let err = point("{x: 1, y: 2}", Some(Srid::Cartesian3D)).unwrap_err();
        assert!(err.contains("coordinate dimension"), "{err}");
    }

    #[test]
    fn every_rejection_names_the_cell_and_the_core_message() {
        for (cell, needle) in [
            ("{x: 1, y: 2, crs: 'mars'}", "unknown crs"),
            ("{longitude: 1, latitude: 91}", "latitude"),
            ("{x: null, y: 2}", "expected a number"),
            ("POINT(1 2)", "expected '{'"),
            ("{x: 1}", "requires either"),
            ("{x: 1, y: 2} extra", "unexpected text"),
            ("{x: 1, x: 2, y: 3}", "given twice"),
            ("{x: 1e999, y: 2}", "finite"),
            ("{x: 1, y: 2", "expected ','"),
        ] {
            let err = point(cell, None).unwrap_err();
            assert!(
                err.contains(&format!("'{cell}' is not a valid point")),
                "{err}"
            );
            assert!(err.contains(needle), "{cell}: {err}");
        }
    }

    #[test]
    fn headers_parse_with_bare_or_quoted_case_insensitive_crs() {
        let spec_of = |field: &str| match parse_column(field).unwrap() {
            Column::Prop { spec: Some(s), .. } => s,
            other => panic!("{other:?}"),
        };
        for (field, default) in [
            ("p:point", None),
            ("p:point{crs:wgs-84}", Some(Srid::Wgs84_2D)),
            ("p:POINT{ crs : 'WGS-84-3D' }", Some(Srid::Wgs84_3D)),
            ("p:point{crs:Cartesian}", Some(Srid::Cartesian2D)),
            ("p:point{crs:cartesian-3d}", Some(Srid::Cartesian3D)),
        ] {
            assert_eq!(spec_of(field), PropSpec::Point(spec(default)), "{field}");
        }
        assert_eq!(
            spec_of("p:point{crs:wgs-84}[]"),
            PropSpec::PointArray(spec(Some(Srid::Wgs84_2D)))
        );
        assert_eq!(spec_of("p:point[]"), PropSpec::PointArray(spec(None)));
        assert_eq!(
            spec_of("p:point{crs:wgs-84}[]").label(),
            "point{crs:wgs-84}[]"
        );
    }

    #[test]
    fn malformed_point_headers_are_typed_header_errors() {
        for field in [
            "p:point{}",
            "p:point{crs:mars}",
            "p:point{dimensions:2}",
            "p:point{crs:wgs-84,crs:wgs-84}",
            "p:point{crs:wgs-84",
            "p:pointer",
            "p:point{crs}",
        ] {
            let err = parse_column(field).unwrap_err();
            assert!(err.contains(&format!("'{field}'")), "{field}: {err}");
        }
        assert!(parse_column("p:duration")
            .unwrap_err()
            .contains("unsupported type"));
    }

    #[test]
    fn arrays_split_on_semicolons_outside_maps() {
        let value = array_from_text(
            spec(None),
            "{x: 1, y: 2}; {longitude: 3, latitude: 4, crs: 'wgs-84'}",
        )
        .unwrap();
        let Value::List(items) = value else {
            panic!("not a list")
        };
        assert_eq!(items.len(), 2);
        assert!(array_from_text(spec(None), "{x: 1, y: 2};").is_err());
        assert!(array_from_text(spec(None), "{x: 1, y: 2}; {x: 1}").is_err());
    }

    #[test]
    fn an_empty_cell_is_a_missing_property_and_an_untyped_one_stays_a_string() {
        let spec = PropSpec::Point(spec(None));
        assert_eq!(coerce(&Cell::Str(String::new()), spec).unwrap(), None);
        assert_eq!(coerce(&Cell::Null, spec).unwrap(), None);
        assert!(coerce(&Cell::Int(1), spec)
            .unwrap_err()
            .contains("cannot be read as point"));
    }
}
