//! The persistence-JSON reader: tagged v2/legacy JSON back to CypherValue,
//! strict on every malformed tag, shared by every checkpoint codec.

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
use indexmap::IndexMap;
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::offset::parse_numeric_offset;
use crate::value::{Coord2D, CypherValue, GeometryValue, IsoDuration, PointValue};

use super::Error;

/// The reader's constructor of the one persistence error type (see
/// [`super::Error`]).
pub(super) fn invalid(path: &str, message: impl Into<String>) -> Error {
    Error::at(path, message)
}

pub(super) fn field<'a>(
    obj: &'a JsonMap<String, JsonValue>,
    name: &str,
    path: &str,
) -> Result<&'a JsonValue, Error> {
    obj.get(name)
        .ok_or_else(|| invalid(&format!("{path}.{name}"), "missing required field"))
}

pub(super) fn string<'a>(val: &'a JsonValue, path: &str) -> Result<&'a str, Error> {
    val.as_str().ok_or_else(|| invalid(path, "expected string"))
}

fn integer(val: &JsonValue, path: &str) -> Result<i64, Error> {
    val.as_i64()
        .ok_or_else(|| invalid(path, "expected signed 64-bit integer"))
}

fn number(val: &JsonValue, path: &str) -> Result<f64, Error> {
    val.as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| invalid(path, "expected finite number"))
}

pub(super) fn array<'a>(val: &'a JsonValue, path: &str) -> Result<&'a [JsonValue], Error> {
    val.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(path, "expected array"))
}

pub(super) fn keys(
    obj: &JsonMap<String, JsonValue>,
    allowed: &[&str],
    path: &str,
) -> Result<(), Error> {
    if let Some(key) = obj.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(invalid(&format!("{path}.{key}"), "unrecognized field"));
    }
    Ok(())
}

/// Decode standalone persistence JSON (which follows version-2 tag rules).
pub fn try_json_to_cypher_value(val: &JsonValue) -> Result<CypherValue, Error> {
    try_json_to_cypher_value_v2(val)
}

/// Decode version-2 snapshot values. Known tags are strict; the exact
/// `{"__type":"map","value":{...}}` form escapes ordinary maps.
///
/// ```
/// use relate_model::{CypherValue, serde_value::{
///     cypher_value_to_json, try_json_to_cypher_value_v2,
///     try_json_to_cypher_value_legacy, try_json_to_param_value,
/// }};
/// use serde_json::json;
///
/// let point = json!({"__type":"point", "srid":4326, "x":1.5, "y":-2.25});
/// assert!(matches!(try_json_to_cypher_value_v2(&point)?, CypherValue::Point(_)));
/// // A v2 escaped map cannot be mistaken for a point.
/// let escaped = json!({"__type":"map", "value":{"__type":"point", "x":1}});
/// let map = try_json_to_cypher_value_v2(&escaped)?;
/// assert!(matches!(map, CypherValue::Map(_)));
/// assert_eq!(cypher_value_to_json(&map)?, escaped);
/// // In v1, __type=map is ordinary data; its nested values still use v1 rules.
/// let legacy_map = json!({"__type":"map", "value":{"x":1}});
/// let legacy = try_json_to_cypher_value_legacy(&legacy_map)?;
/// assert!(matches!(&legacy, CypherValue::Map(m) if m.contains_key("value")));
/// assert!(try_json_to_cypher_value_legacy(&escaped).is_err());
/// // User parameters never infer typed values from __type.
/// assert!(matches!(try_json_to_param_value(&point)?, CypherValue::Map(_)));
///
/// let invalid = json!({"__type":"point", "srid":4326, "x":1.5});
/// assert_eq!(try_json_to_cypher_value_v2(&invalid).unwrap_err().path, "$.y");
/// assert!(serde_json::from_value::<CypherValue>(invalid).is_err());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn try_json_to_cypher_value_v2(val: &JsonValue) -> Result<CypherValue, Error> {
    decode(val, "$", DecodeMode::V2)
}

/// Decode version-1 snapshots. `__type=map` is ordinary map data in v1;
/// valid historical typed tags still have their original interpretation.
pub fn try_json_to_cypher_value_legacy(val: &JsonValue) -> Result<CypherValue, Error> {
    decode(val, "$", DecodeMode::Legacy)
}

/// Decode user-supplied JSON parameters. Objects are always ordinary maps,
/// including those with `__type`; typed values require explicit query constructors.
pub fn try_json_to_param_value(val: &JsonValue) -> Result<CypherValue, Error> {
    decode(val, "$", DecodeMode::Parameter)
}

/// Selects whether `__type` is interpreted as a persistence tag and whether
/// the v2 map envelope is recognized. Parameters treat every object as a map.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DecodeMode {
    Legacy,
    V2,
    Parameter,
}

fn decode_map(
    obj: &JsonMap<String, JsonValue>,
    path: &str,
    mode: DecodeMode,
) -> Result<CypherValue, Error> {
    Ok(CypherValue::Map(decode_entries(obj, path, mode)?))
}

/// The one keyed-entry decode loop: every child path derives from the
/// container's own `path`, each key is cloned once, each value recurses
/// with the same mode — the loop `decode_map` and the property decoders
/// share, never written twice.
fn decode_entries<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a JsonValue)>,
    path: &str,
    mode: DecodeMode,
) -> Result<IndexMap<String, CypherValue>, Error> {
    let mut result = IndexMap::new();
    for (key, value) in entries {
        let child = format!("{path}.{key}");
        result.insert(key.clone(), decode(value, &child, mode)?);
    }
    Ok(result)
}

fn decode(val: &JsonValue, path: &str, mode: DecodeMode) -> Result<CypherValue, Error> {
    match val {
        JsonValue::Null => Ok(CypherValue::Null),
        JsonValue::Bool(b) => Ok(CypherValue::Bool(*b)),
        JsonValue::Number(_) => match number_token(val, path)? {
            NumberToken::Int(i) => Ok(CypherValue::Int(i)),
            NumberToken::Float(f) => Ok(CypherValue::Float(f)),
        },
        JsonValue::String(s) => Ok(CypherValue::Str(s.clone())),
        JsonValue::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, item)| decode(item, &format!("{path}[{i}]"), mode))
            .collect::<Result<Vec<_>, _>>()
            .map(CypherValue::List),
        JsonValue::Object(obj) => {
            // A parameter object is always a user map — no tag reading at
            // all (the one mode with no tag policy).
            if mode == DecodeMode::Parameter {
                return decode_map(obj, path, mode);
            }
            let Some(tag) = obj.get("__type").and_then(JsonValue::as_str) else {
                return decode_map(obj, path, mode);
            };
            if tag == "map" && mode == DecodeMode::V2 {
                keys(obj, &["__type", "value"], path)?;
                let contents = field(obj, "value", path)?
                    .as_object()
                    .ok_or_else(|| invalid(&format!("{path}.value"), "expected object"))?;
                return decode_map(contents, path, mode);
            }
            let value = match tag {
                "date" => decode_date(obj, path)?,
                "time" => decode_time(obj, path)?,
                "datetime" => decode_datetime(obj, path)?,
                "localdatetime" => decode_localdatetime(obj, path)?,
                "duration" => decode_duration(obj, path)?,
                "point" => decode_point(obj, path)?,
                "geometry" => CypherValue::Geometry(decode_geometry(obj, path, mode)?),
                "vector" => super::vector::decode(obj, path)?,
                // ADR-0747: the strict RFC-9562 parse — a malformed UUID
                // text names the property path, never a silent fallback.
                // V2 only: the tag and marker 4 shipped together, so a
                // legacy file's `__type: "uuid"` object is user data and
                // stays a map.
                "uuid" if mode == DecodeMode::V2 => decode_uuid(obj, path)?,
                "bytes" if mode == DecodeMode::V2 => decode_bytes(obj, path)?,
                _ => return decode_map(obj, path, mode),
            };
            Ok(value)
        }
    }
}

/// The `__type: "date"` payload — one date text.
fn decode_date(obj: &JsonMap<String, JsonValue>, path: &str) -> Result<CypherValue, Error> {
    keys(obj, &["__type", "value"], path)?;
    let s = string(field(obj, "value", path)?, &format!("{path}.value"))?;
    Ok(CypherValue::Date(s.parse::<NaiveDate>().map_err(|e| {
        invalid(&format!("{path}.value"), e.to_string())
    })?))
}

/// The `__type: "time"` payload — a clock text plus the optional offset.
fn decode_time(obj: &JsonMap<String, JsonValue>, path: &str) -> Result<CypherValue, Error> {
    keys(obj, &["__type", "value", "offset"], path)?;
    let s = string(field(obj, "value", path)?, &format!("{path}.value"))?;
    let t = NaiveTime::parse_from_str(s, "%H:%M:%S%.f")
        .map_err(|e| invalid(&format!("{path}.value"), e.to_string()))?;
    let offset = obj
        .get("offset")
        .map(|o| {
            parse_numeric_offset(string(o, &format!("{path}.offset"))?).ok_or_else(|| {
                invalid(
                    &format!("{path}.offset"),
                    "expected ASCII ±HH:MM offset within 24 hours",
                )
            })
        })
        .transpose()?;
    Ok(CypherValue::Time(t, offset))
}

/// The `__type: "datetime"` payload — the canonical writer-form instant
/// plus the optional zone name.
fn decode_datetime(obj: &JsonMap<String, JsonValue>, path: &str) -> Result<CypherValue, Error> {
    keys(obj, &["__type", "value", "timezone"], path)?;
    let s = string(field(obj, "value", path)?, &format!("{path}.value"))?;
    let dt = parse_persistence_datetime(s)
        .map_err(|e| invalid(&format!("{path}.value"), e.to_string()))?;
    let tz = obj
        .get("timezone")
        .map(|v| string(v, &format!("{path}.timezone")).map(str::to_owned))
        .transpose()?;
    Ok(CypherValue::DateTime(dt, tz))
}

/// The `__type: "localdatetime"` payload — one local instant text.
fn decode_localdatetime(
    obj: &JsonMap<String, JsonValue>,
    path: &str,
) -> Result<CypherValue, Error> {
    keys(obj, &["__type", "value"], path)?;
    let s = string(field(obj, "value", path)?, &format!("{path}.value"))?;
    Ok(CypherValue::LocalDateTime(
        NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
            .map_err(|e| invalid(&format!("{path}.value"), e.to_string()))?,
    ))
}

/// The `__type: "duration"` payload — the four components.
fn decode_duration(obj: &JsonMap<String, JsonValue>, path: &str) -> Result<CypherValue, Error> {
    keys(
        obj,
        &["__type", "months", "days", "seconds", "nanoseconds"],
        path,
    )?;
    let component = |name: &str| integer(field(obj, name, path)?, &format!("{path}.{name}"));
    Ok(CypherValue::Duration(IsoDuration::new(
        component("months")?,
        component("days")?,
        component("seconds")?,
        component("nanoseconds")?,
    )))
}

/// The `__type: "point"` payload — the SRID and the two or three
/// coordinates.
fn decode_point(obj: &JsonMap<String, JsonValue>, path: &str) -> Result<CypherValue, Error> {
    keys(obj, &["__type", "srid", "x", "y", "z"], path)?;
    let srid = i32::try_from(integer(field(obj, "srid", path)?, &format!("{path}.srid"))?)
        .map_err(|_| invalid(&format!("{path}.srid"), "SRID exceeds i32 range"))?;
    let coordinate = |name: &str| number(field(obj, name, path)?, &format!("{path}.{name}"));
    let z = obj
        .get("z")
        .map(|v| number(v, &format!("{path}.z")))
        .transpose()?;
    Ok(CypherValue::Point(PointValue {
        srid,
        x: coordinate("x")?,
        y: coordinate("y")?,
        z,
    }))
}

/// The `__type: "uuid"` payload — the strict RFC-9562 parse (ADR-0747).
fn decode_uuid(obj: &JsonMap<String, JsonValue>, path: &str) -> Result<CypherValue, Error> {
    keys(obj, &["__type", "value"], path)?;
    let s = string(field(obj, "value", path)?, &format!("{path}.value"))?;
    Ok(CypherValue::Uuid(crate::uuid::uuid_parse(s).ok_or_else(
        || invalid(&format!("{path}.value"), "expected an RFC-9562 UUID string"),
    )?))
}

/// The `__type: "bytes"` payload — strict standard padded base64
/// (ADR-0915).
fn decode_bytes(obj: &JsonMap<String, JsonValue>, path: &str) -> Result<CypherValue, Error> {
    keys(obj, &["__type", "value"], path)?;
    let s = string(field(obj, "value", path)?, &format!("{path}.value"))?;
    let bytes = crate::bytes_from_base64(s).ok_or_else(|| {
        invalid(
            &format!("{path}.value"),
            "expected a standard padded base64 string",
        )
    })?;
    Ok(CypherValue::Bytes(bytes.into()))
}

/// The one number classification: which `CypherValue` a JSON number
/// spells — an i64 integer, an out-of-i64-range integer (the typed
/// refusal), or a float. The rule and its one error text live here,
/// consulted by `decode`'s Number arm and the vector token below.
pub(super) enum NumberToken {
    Int(i64),
    Float(f64),
}

pub(super) fn number_token(val: &JsonValue, path: &str) -> Result<NumberToken, Error> {
    match val {
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(NumberToken::Int(i))
            } else if n.is_u64() {
                Err(invalid(path, super::INTEGER_OUT_OF_RANGE))
            } else {
                Ok(NumberToken::Float(number(val, path)?))
            }
        }
        _ => Err(invalid(path, "expected a number")),
    }
}

fn decode_geometry(
    obj: &JsonMap<String, JsonValue>,
    path: &str,
    mode: DecodeMode,
) -> Result<GeometryValue, Error> {
    let srid = i32::try_from(integer(field(obj, "srid", path)?, &format!("{path}.srid"))?)
        .map_err(|_| invalid(&format!("{path}.srid"), "SRID exceeds i32 range"))?;
    let kind = string(
        field(obj, "geometry_type", path)?,
        &format!("{path}.geometry_type"),
    )?;
    // The kind is decided once, here: the coordinate kinds and the
    // collection differ in exactly the fourth allowed key, so the
    // allow-list is derived from that one question and validated once —
    // no arm re-tests the discriminator string.
    let payload_key = if kind == "GeometryCollection" {
        "geometries"
    } else {
        "coordinates"
    };
    keys(obj, &["__type", "geometry_type", "srid", payload_key], path)?;
    // The payload is read once, beside the key it was validated under —
    // every arm consumes this value, no arm re-derives its own field
    // name.
    let payload = field(obj, payload_key, path)?;
    let payload_path = format!("{path}.{payload_key}");
    let geometry = match kind {
        "LineString" => GeometryValue::LineString {
            coordinates: decode_coords(payload, &payload_path)?,
            srid,
        },
        "MultiPoint" => GeometryValue::MultiPoint {
            points: decode_coords(payload, &payload_path)?,
            srid,
        },
        "Polygon" => GeometryValue::Polygon {
            rings: decode_nested_coords(payload, &payload_path)?,
            srid,
        },
        "MultiLineString" => GeometryValue::MultiLineString {
            lines: decode_nested_coords(payload, &payload_path)?,
            srid,
        },
        "MultiPolygon" => {
            let polygons = array(payload, &payload_path)?
                .iter()
                .enumerate()
                .map(|(i, v)| decode_nested_coords(v, &format!("{payload_path}[{i}]")))
                .collect::<Result<_, _>>()?;
            GeometryValue::MultiPolygon { polygons, srid }
        }
        "GeometryCollection" => {
            let geometries = array(payload, &payload_path)?
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let at = format!("{payload_path}[{i}]");
                    match decode(item, &at, mode)? {
                        CypherValue::Geometry(g) => Ok(g),
                        _ => Err(invalid(&at, "expected tagged geometry")),
                    }
                })
                .collect::<Result<_, _>>()?;
            GeometryValue::GeometryCollection { geometries, srid }
        }
        _ => {
            return Err(invalid(
                &format!("{path}.geometry_type"),
                "unknown geometry type",
            ))
        }
    };
    Ok(geometry)
}

fn decode_nested_coords(val: &JsonValue, path: &str) -> Result<Vec<Vec<Coord2D>>, Error> {
    array(val, path)?
        .iter()
        .enumerate()
        .map(|(i, v)| decode_coords(v, &format!("{path}[{i}]")))
        .collect()
}

fn decode_coords(val: &JsonValue, path: &str) -> Result<Vec<Coord2D>, Error> {
    array(val, path)?
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let at = format!("{path}[{i}]");
            let pair = array(v, &at)?;
            if pair.len() != 2 {
                return Err(invalid(&at, "expected exactly two coordinates"));
            }
            Ok([
                number(&pair[0], &format!("{at}[0]"))?,
                number(&pair[1], &format!("{at}[1]"))?,
            ])
        })
        .collect()
}

pub fn try_json_to_props(
    obj: &JsonMap<String, JsonValue>,
) -> Result<IndexMap<String, CypherValue>, Error> {
    try_json_to_props_v2(obj)
}

/// Decode version-2 snapshot properties, retaining property-key error paths.
pub fn try_json_to_props_v2(
    obj: &JsonMap<String, JsonValue>,
) -> Result<IndexMap<String, CypherValue>, Error> {
    decode_props(obj, DecodeMode::V2)
}

/// Decode version-1 snapshot properties (where `__type=map` was ordinary data).
pub fn try_json_to_props_legacy(
    obj: &JsonMap<String, JsonValue>,
) -> Result<IndexMap<String, CypherValue>, Error> {
    decode_props(obj, DecodeMode::Legacy)
}

/// Decode version-2 properties from borrowed `(key, value)` entries, so a
/// caller holding any keyed collection decodes without rebuilding a map.
pub fn try_json_entries_to_props_v2<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a JsonValue)>,
) -> Result<IndexMap<String, CypherValue>, Error> {
    decode_props(entries, DecodeMode::V2)
}

/// [`try_json_entries_to_props_v2`] for version-1 properties.
pub fn try_json_entries_to_props_legacy<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a JsonValue)>,
) -> Result<IndexMap<String, CypherValue>, Error> {
    decode_props(entries, DecodeMode::Legacy)
}

fn decode_props<'a>(
    entries: impl IntoIterator<Item = (&'a String, &'a JsonValue)>,
    mode: DecodeMode,
) -> Result<IndexMap<String, CypherValue>, Error> {
    decode_entries(entries, "$", mode)
}

/// Decode the exact canonical `to_rfc3339` writer form (chrono's own
/// parser rejects expanded years such as `+262142` that the writer
/// emits, so the accepted input is pinned by round-tripping: a string
/// that re-serializes to itself).
fn parse_persistence_datetime(s: &str) -> Result<DateTime<FixedOffset>, chrono::ParseError> {
    match DateTime::parse_from_rfc3339(s) {
        // The ordinary writer form: accepted exactly as chrono reads it —
        // every RFC-3339 text this path always took, no stricter (the
        // load-bearing range guard stays: `to_rfc3339` panics on a local
        // time outside chrono's range).
        Ok(dt) => {
            if dt
                .naive_utc()
                .checked_add_signed(Duration::seconds(i64::from(dt.offset().local_minus_utc())))
                .is_none()
            {
                return Err(rejected());
            }
            Ok(dt)
        }
        // The expanded-year writer form (`+262142-…`), which chrono's RFC
        // 3339 reader rejects but `to_rfc3339` emits: the one
        // canonicality statement lives here and only here — the text
        // must survive its own round trip.
        Err(original) => {
            let dt = DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%:z")?;
            if dt
                .naive_utc()
                .checked_add_signed(Duration::seconds(i64::from(dt.offset().local_minus_utc())))
                .is_some()
                && dt.to_rfc3339() == s
            {
                Ok(dt)
            } else {
                Err(original)
            }
        }
    }
}

/// The typed "not the canonical writer form" refusal — chrono's
/// `ParseError` is opaque, so the carrier is a real (always-failing)
/// parse, the same type every caller already maps.
fn rejected() -> chrono::ParseError {
    DateTime::<FixedOffset>::parse_from_rfc3339("")
        .expect_err("the empty string never parses as an RFC 3339 datetime")
}
