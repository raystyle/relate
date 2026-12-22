//! The persistence-JSON writer: CypherValue to tagged v2 JSON
//! (`__type` tags, the `map` escape), shared by every checkpoint codec.
//! A vector is spelled as its element list by
//! [`cypher_value_to_json`] — the interchange spelling (Arrow, typed
//! exports, `Serialize`); [`props_to_json`] is the storage entry and
//! writes the packed buffer (ADR-0735).

use chrono::{Duration, FixedOffset};
use indexmap::IndexMap;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::value::{Coord2D, CypherValue, GeometryValue};

use super::Error;

/// The writer's constructor of the one persistence error type (see
/// [`super::Error`]).
pub(super) fn encode_error(path: &str, message: impl Into<String>) -> Error {
    Error::at(path, message)
}

pub(super) fn finite_number(f: f64, path: &str) -> Result<JsonValue, Error> {
    serde_json::Number::from_f64(f)
        .map(JsonValue::Number)
        .ok_or_else(|| encode_error(path, "expected finite number"))
}

fn require_minute_offset(offset: &FixedOffset, path: &str) -> Result<(), Error> {
    if offset.local_minus_utc() % 60 != 0 {
        return Err(encode_error(
            path,
            "offset must be a whole number of minutes",
        ));
    }
    Ok(())
}

/// Encode a persistence value as v2 JSON, rejecting values that cannot round-trip.
/// Temporal, spatial, duration and vector values use `__type` tags, while user
/// maps containing `__type` use the versioned `map` escape.
/// A `DateTime` also requires a minute-aligned fixed offset whose UTC instant
/// plus offset fits chrono's local `NaiveDateTime` range. Otherwise this returns
/// an [`EncodeError`] with the nested value path before RFC3339 formatting;
/// `serde::Serialize` reports the same error.
///
/// ```
/// use relate_model::{CypherValue, serde_value::{
///     cypher_value_to_json, props_to_json, try_json_to_cypher_value_v2,
/// }};
/// use relate_model::value::PointValue;
/// use indexmap::IndexMap;
///
/// let point = CypherValue::Point(PointValue::cartesian_3d(1.5, -2.25, 3.0));
/// let value = CypherValue::Map(IndexMap::from([
///     ("__type".into(), CypherValue::Str("user data".into())),
///     ("place".into(), point),
/// ]));
/// let json = cypher_value_to_json(&value)?;
/// assert_eq!(json["__type"], "map");
/// assert_eq!(json["value"]["place"]["__type"], "point");
/// assert_eq!(try_json_to_cypher_value_v2(&json)?, value);
///
/// let invalid = CypherValue::Point(PointValue::cartesian_3d(1.5, f64::INFINITY, 3.0));
/// assert_eq!(cypher_value_to_json(&invalid).unwrap_err().path, "$.y");
/// let props = IndexMap::from([("place".into(), invalid)]);
/// assert_eq!(props_to_json(&props).unwrap_err().path, "$.place.y");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A fixed offset can be valid even when its local time lies outside chrono's
/// range. Canonical expanded-year values *inside* the range still round-trip:
///
/// ```
/// use chrono::{Duration, FixedOffset, NaiveDateTime, TimeZone};
/// use relate_model::{CypherValue, serde_value::{
///     cypher_value_to_json, props_to_json, try_json_to_cypher_value_v2,
/// }};
/// use indexmap::IndexMap;
///
/// let plus_one = FixedOffset::east_opt(3600).unwrap();
/// let invalid = CypherValue::DateTime(plus_one.from_utc_datetime(&NaiveDateTime::MAX), None);
/// let error = cypher_value_to_json(&invalid).unwrap_err();
/// assert_eq!(error.path, "$");
/// assert_eq!(error.message, "DateTime local time out of range");
/// let nested = CypherValue::Map(IndexMap::from([("items".into(), CypherValue::List(vec![invalid]))]));
/// let props = IndexMap::from([("payload".into(), nested)]);
/// assert_eq!(props_to_json(&props).unwrap_err().path, "$.payload.items[0]");
/// assert!(serde_json::to_value(&CypherValue::Map(props)).unwrap_err()
///     .to_string().contains("$.payload.items[0]"));
///
/// for (utc, offset, expected) in [
///     (NaiveDateTime::MAX - Duration::hours(1), 3600,
///      "+262142-12-31T23:59:59.999999999+01:00"),
///     (NaiveDateTime::MIN + Duration::hours(1), -3600,
///      "-262143-01-01T00:00:00-01:00"),
/// ] {
///     let fixed = FixedOffset::east_opt(offset).unwrap();
///     let value = CypherValue::DateTime(fixed.from_utc_datetime(&utc), None);
///     let json = cypher_value_to_json(&value)?;
///     assert_eq!(json["value"], expected);
///     assert_eq!(try_json_to_cypher_value_v2(&json)?, value);
///     assert_eq!(serde_json::from_value::<CypherValue>(serde_json::to_value(&value)?)?, value);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn cypher_value_to_json(val: &CypherValue) -> Result<JsonValue, Error> {
    encode(val, "$", super::vector::VectorForm::Elements)
}

fn encode(
    val: &CypherValue,
    path: &str,
    form: super::vector::VectorForm,
) -> Result<JsonValue, Error> {
    Ok(match val {
        CypherValue::Null => JsonValue::Null,
        CypherValue::Bool(b) => JsonValue::Bool(*b),
        CypherValue::Int(i) => JsonValue::Number((*i).into()),
        CypherValue::Float(f) => finite_number(*f, path)?,
        CypherValue::Str(s) => JsonValue::String(s.clone()),
        // The durable UUID tag (ADR-0747): the hyphenated text under
        // `__type: "uuid"`, decoded by the strict RFC-9562 parser.
        CypherValue::Uuid(u) => {
            serde_json::json!({"__type": "uuid", "value": crate::uuid::uuid_hyphenated(*u)})
        }
        // The durable bytes tag (ADR-0915): standard padded base64 under
        // `__type: "bytes"`, decoded strictly.
        CypherValue::Bytes(b) => {
            serde_json::json!({"__type": "bytes", "value": crate::bytes_to_base64(b)})
        }
        CypherValue::List(items) => JsonValue::Array(
            items
                .iter()
                .enumerate()
                .map(|(i, item)| encode(item, &format!("{path}[{i}]"), form))
                .collect::<Result<_, _>>()?,
        ),
        CypherValue::Map(map) => {
            let obj = encode_map(map, path, form)?;
            if map.contains_key("__type") {
                serde_json::json!({"__type": "map", "value": obj})
            } else {
                JsonValue::Object(obj)
            }
        }
        CypherValue::Date(d) => serde_json::json!({"__type": "date", "value": d.to_string()}),
        CypherValue::Time(t, tz) => {
            let mut obj = serde_json::json!({
                "__type": "time", "value": t.format("%H:%M:%S%.f").to_string(),
            });
            if let Some(offset) = tz {
                require_minute_offset(offset, path)?;
                obj["offset"] = JsonValue::String(crate::offset::format_numeric_offset(offset));
            }
            obj
        }
        CypherValue::DateTime(dt, tz_name) => {
            require_minute_offset(dt.offset(), path)?;
            if dt
                .naive_utc()
                .checked_add_signed(Duration::seconds(i64::from(dt.offset().local_minus_utc())))
                .is_none()
            {
                return Err(encode_error(path, "DateTime local time out of range"));
            }
            let mut obj = serde_json::json!({"__type": "datetime", "value": dt.to_rfc3339()});
            if let Some(name) = tz_name {
                obj["timezone"] = JsonValue::String(name.clone());
            }
            obj
        }
        CypherValue::LocalDateTime(ldt) => serde_json::json!({
            "__type": "localdatetime", "value": ldt.format("%Y-%m-%dT%H:%M:%S%.f").to_string(),
        }),
        CypherValue::Duration(d) => serde_json::json!({
            "__type": "duration", "months": d.months, "days": d.days,
            "seconds": d.seconds, "nanoseconds": d.nanoseconds,
        }),
        CypherValue::Point(p) => {
            let mut obj = serde_json::json!({"__type": "point", "srid": p.srid});
            obj["x"] = finite_number(p.x, &format!("{path}.x"))?;
            obj["y"] = finite_number(p.y, &format!("{path}.y"))?;
            if let Some(z) = p.z {
                obj["z"] = finite_number(z, &format!("{path}.z"))?;
            }
            obj
        }
        CypherValue::Geometry(g) => encode_geometry(g, path)?,
        // The vector's v2 JSON spelling is the one place the packed
        // buffer and the element list are told apart (ADR-0735) — the
        // form decides, the verdict (ADR-0706's invariant) is shared.
        CypherValue::Vector { coord, coords } => super::vector::encode(*coord, coords, path, form)?,
        CypherValue::Node { .. } | CypherValue::Relationship { .. } | CypherValue::Path { .. } => {
            return Err(encode_error(
                path,
                "graph entity is not a persistence property",
            ));
        }
    })
}

fn encode_map(
    map: &IndexMap<String, CypherValue>,
    path: &str,
    form: super::vector::VectorForm,
) -> Result<JsonMap<String, JsonValue>, Error> {
    map.iter()
        .map(|(key, value)| Ok((key.clone(), encode(value, &format!("{path}.{key}"), form)?)))
        .collect()
}

fn encode_coords(coords: &[Coord2D], path: &str) -> Result<JsonValue, Error> {
    Ok(JsonValue::Array(
        coords
            .iter()
            .enumerate()
            .map(|(i, c)| {
                Ok(JsonValue::Array(vec![
                    finite_number(c[0], &format!("{path}[{i}][0]"))?,
                    finite_number(c[1], &format!("{path}[{i}][1]"))?,
                ]))
            })
            .collect::<Result<_, Error>>()?,
    ))
}

fn encode_nested_coords(groups: &[Vec<Coord2D>], path: &str) -> Result<JsonValue, Error> {
    Ok(JsonValue::Array(
        groups
            .iter()
            .enumerate()
            .map(|(i, coords)| encode_coords(coords, &format!("{path}[{i}]")))
            .collect::<Result<_, _>>()?,
    ))
}

fn encode_geometry(g: &GeometryValue, path: &str) -> Result<JsonValue, Error> {
    let mut obj = serde_json::json!({
        "__type": "geometry", "geometry_type": g.type_name(), "srid": g.srid(),
    });
    let at = format!("{path}.coordinates");
    match g {
        GeometryValue::LineString { coordinates, .. } => {
            obj["coordinates"] = encode_coords(coordinates, &at)?
        }
        GeometryValue::Polygon { rings, .. } => {
            obj["coordinates"] = encode_nested_coords(rings, &at)?
        }
        GeometryValue::MultiPoint { points, .. } => {
            obj["coordinates"] = encode_coords(points, &at)?
        }
        GeometryValue::MultiLineString { lines, .. } => {
            obj["coordinates"] = encode_nested_coords(lines, &at)?
        }
        GeometryValue::MultiPolygon { polygons, .. } => {
            obj["coordinates"] = JsonValue::Array(
                polygons
                    .iter()
                    .enumerate()
                    .map(|(i, polygon)| encode_nested_coords(polygon, &format!("{at}[{i}]")))
                    .collect::<Result<_, _>>()?,
            );
        }
        GeometryValue::GeometryCollection { geometries, .. } => {
            obj["geometries"] = JsonValue::Array(
                geometries
                    .iter()
                    .enumerate()
                    .map(|(i, geometry)| {
                        encode_geometry(geometry, &format!("{path}.geometries[{i}]"))
                    })
                    .collect::<Result<_, _>>()?,
            );
        }
    }
    Ok(obj)
}

/// Encode a property map with the same fallible persistence writer; the
/// error path names the property key (for example `$.place.y`).
pub fn props_to_json(
    props: &IndexMap<String, CypherValue>,
) -> Result<JsonMap<String, JsonValue>, Error> {
    // The storage spelling (ADR-0735): the packed buffer, not the
    // element list.
    encode_map(props, "$", super::vector::VectorForm::Packed)
}
