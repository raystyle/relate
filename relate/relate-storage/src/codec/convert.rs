//! Relate GraphData property JSON (`__type` tags) helpers.
//!
//! The general `Value` <-> CypherValue bridge lives in relate-core
//! (`relate_core::{value_to_cypher, cypher_to_value}`).

use std::collections::BTreeMap;

use relate_core::{cypher_to_value, value_to_cypher, Error, PropertyMap, Result, Temporal, Value};
use relate_model::serde_value::{cypher_value_to_json, props_to_json};
use relate_model::{CypherValue, IndexMap};
use serde_json::Value as JsonValue;

pub fn props_to_cypher_json(props: &PropertyMap) -> Result<serde_json::Map<String, JsonValue>> {
    props_to_json(&props_to_cypher(props)?)
        .map_err(|e| Error::storage(format!("invalid graph property {e}")))
}

/// A property map as the folder codec exchange carries it (ADR-0834 §4):
/// the persisted form, proven wire-encodable — every value through the
/// one JSON encoder the exchange serializes `CypherValue` with, so a
/// value no codec can receive (a NaN or infinite float, an out-of-range
/// temporal) fails here as a typed storage error, before any codec is
/// called.
pub(crate) fn props_to_exchange(props: &PropertyMap) -> Result<IndexMap<String, CypherValue>> {
    let properties = props_to_cypher(props)?;
    for (key, value) in &properties {
        cypher_value_to_json(value)
            .map_err(|e| Error::storage(format!("invalid graph property $.{key}: {e}")))?;
    }
    Ok(properties)
}

/// A property map as the persisted `CypherValue` form every checkpoint
/// writes — the JSON codecs' detour and the folder codec exchange
/// (ADR-0834 §4) alike.
fn props_to_cypher(props: &PropertyMap) -> Result<IndexMap<String, CypherValue>> {
    // The core bridge can narrow or stringify some temporals and lists a
    // byte array's values (ADR-0327). Inspect the original values (including
    // nested ones) before converting any property.
    for (key, value) in props {
        validate_persistable(value, &format!("$.{key}"))?;
    }
    Ok(props
        .iter()
        .map(|(key, value)| (key.clone(), value_to_cypher(value)))
        .collect())
}

fn validate_persistable(value: &Value, path: &str) -> Result<()> {
    let reason = match value {
        Value::Temporal(t) => match &**t {
            Temporal::CivilDate { .. } => Some("unsupported CivilDate"),
            Temporal::CivilDateTime { .. } => Some("unsupported CivilDateTime"),
            // The far-year zoned twin (ADR-0683) joins the civil forms here:
            // the JSON checkpoint bridge is chrono-bound (ADR-0087); the WAL
            // carries it natively.
            Temporal::CivilZoned(_) => Some("unsupported CivilZoned"),
            Temporal::Duration { nanos, .. }
                if i64::try_from(nanos / 1_000_000_000).is_err() =>
            {
                Some("Duration seconds out of range")
            }
            Temporal::Time { offset, .. } | Temporal::DateTime { offset, .. }
                // Chrono's FixedOffset::east_opt accepts only (-86400, 86400).
                // The JSON writer represents offsets to minute precision.
                if *offset % 60 != 0 || !(-86_399..=86_399).contains(offset) =>
            {
                Some("invalid temporal offset")
            }
            // The persistable set, named so a new `Temporal` variant is a
            // compile error here: the chrono-range forms, plus Duration and
            // the zoned forms whose guards above passed.
            Temporal::Date(_)
            | Temporal::LocalTime(_)
            | Temporal::LocalDateTime(_)
            | Temporal::Duration { .. }
            | Temporal::Time { .. }
            | Temporal::DateTime { .. } => None,
        },
        Value::List(items) => {
            for (index, item) in items.iter().enumerate() {
                validate_persistable(item, &format!("{path}[{index}]"))?;
            }
            None
        }
        Value::Map(entries) => {
            for (key, item) in entries.iter() {
                validate_persistable(item, &format!("{path}.{key}"))?;
            }
            None
        }
        _ => None,
    };
    match reason {
        Some(reason) => Err(Error::storage(format!(
            "invalid graph property {path}: {reason}"
        ))),
        None => Ok(()),
    }
}

/// Decode a property map's JSON entries through the store's value encoding.
/// Takes the entries by reference (`&Map`, `&BTreeMap` or any iterator of
/// borrowed pairs), so no caller rebuilds an owned map to call it. A decode
/// failure names the property key path (`$.key...`) like the map decoders.
pub fn props_from_cypher_json<'a>(
    props: impl IntoIterator<Item = (&'a String, &'a JsonValue)>,
    value_encoding: u64,
) -> Result<BTreeMap<String, Value>> {
    props_from_cypher(&props_exchange_from_json(props, value_encoding)?)
}

/// A property map's JSON entries decoded through the store's value
/// encoding into the persisted `CypherValue` form — the folder codec
/// exchange's (ADR-0834 §4), for a codec whose files carry the engine's
/// tagged JSON values (ADR-0877).
fn props_exchange_from_json<'a>(
    props: impl IntoIterator<Item = (&'a String, &'a JsonValue)>,
    value_encoding: u64,
) -> Result<IndexMap<String, CypherValue>> {
    relate_model::folder_codec::value_marker::decode_props(props, value_encoding)
        .map_err(|e| Error::storage(e.to_string()))
}

/// The persisted `CypherValue` form back into engine values — the one
/// decode tail [`props_from_cypher_json`] and the folder codec exchange
/// (ADR-0834 §4) share.
pub(crate) fn props_from_cypher(
    props: &IndexMap<String, CypherValue>,
) -> Result<BTreeMap<String, Value>> {
    // The core bridge maps Geometry to Null, including inside lists and maps.
    // Validate the whole property map before converting any of its values.
    for (key, value) in props {
        reject_geometry(value, &format!("$.{key}"))?;
    }
    Ok(props
        .iter()
        .map(|(key, value)| (key.clone(), cypher_to_value(value)))
        .collect())
}

fn reject_geometry(value: &CypherValue, path: &str) -> Result<()> {
    match value {
        CypherValue::Geometry(_) => Err(Error::storage(format!(
            "invalid graph property {path}: unsupported Geometry"
        ))),
        CypherValue::List(items) => {
            for (index, item) in items.iter().enumerate() {
                reject_geometry(item, &format!("{path}[{index}]"))?;
            }
            Ok(())
        }
        CypherValue::Map(entries) => {
            for (key, item) in entries {
                reject_geometry(item, &format!("{path}.{key}"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn borrowed_entries_decode_like_a_map_and_name_the_key_path() {
        let ok: BTreeMap<String, JsonValue> =
            BTreeMap::from([("a".to_owned(), json!(1)), ("b".to_owned(), json!("x"))]);
        let decoded = props_from_cypher_json(&ok, 2).unwrap();
        assert_eq!(decoded.len(), 2);

        let key = "p".to_owned();
        let bad = json!({"__type": "point", "srid": 4326, "x": 1.5});
        let err = props_from_cypher_json([(&key, &bad)], 2).unwrap_err();
        assert!(
            err.to_string().contains("invalid graph property $.p.y"),
            "{err}"
        );
        assert!(props_from_cypher_json(&ok, 9).is_err());
    }
}
