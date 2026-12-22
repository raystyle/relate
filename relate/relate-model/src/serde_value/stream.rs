//! `CypherValue`'s `Deserialize`: the v2 persistence reader, run on the
//! deserializer's own stream instead of a whole `serde_json::Value` tree,
//! so a decoded value costs what the value itself costs — a large list or
//! map never holds a JSON tree beside it.
//!
//! Two steps, one answer. The stream reads the JSON's own shape as a
//! *mirror* — every object a `Map`, every array a `List`, every scalar its
//! value — which a JSON tree and its mirror carry the same facts about.
//! Then [`reinterpret`] applies the v2 rules in place: an object carrying
//! a string `__type` member is the v2 reader's to decide (a tagged value,
//! the `map` escape, or a user map that merely holds the key), so that one
//! object alone goes back to JSON and through
//! [`try_json_to_cypher_value_v2`]; every other object and array keeps its
//! decoded entries. An error names the path the v2 reader would — except
//! an integer past `i64`, refused as the stream reads it at its JSON path
//! (inside a tagged object or the `map` escape, the reader named the
//! decoded path or the tag's own text).

use std::fmt;

use indexmap::IndexMap;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map as JsonMap, Number, Value as JsonValue};

use crate::value::CypherValue;

use super::{try_json_to_cypher_value_v2, Error, INTEGER_OUT_OF_RANGE};

/// The member that marks an object as the v2 reader's to decide.
const TAG: &str = "__type";

/// The root every persistence path starts from — the v2 reader's spelling,
/// which [`Path::Root`] renders and a reader's error path is rebased from.
const ROOT: &str = "$";

/// Where a value sits, rendered only when an error names it.
#[derive(Clone, Copy)]
enum Path<'a> {
    Root,
    Index(&'a Path<'a>, usize),
    Key(&'a Path<'a>, &'a str),
}

impl fmt::Display for Path<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root => f.write_str(ROOT),
            Self::Index(parent, index) => write!(f, "{parent}[{index}]"),
            Self::Key(parent, key) => write!(f, "{parent}.{key}"),
        }
    }
}

/// Decode one v2 persistence value from `deserializer`.
pub(super) fn deserialize<'de, D: de::Deserializer<'de>>(
    deserializer: D,
) -> Result<CypherValue, D::Error> {
    let mirror = MirrorSeed(Path::Root).deserialize(deserializer)?;
    reinterpret(mirror, Path::Root).map_err(de::Error::custom)
}

/// The JSON's own shape, read straight off the stream.
struct MirrorSeed<'p>(Path<'p>);

impl<'de> DeserializeSeed<'de> for MirrorSeed<'_> {
    type Value = CypherValue;

    fn deserialize<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<CypherValue, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for MirrorSeed<'_> {
    type Value = CypherValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any valid JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<CypherValue, E> {
        Ok(CypherValue::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<CypherValue, E> {
        Ok(CypherValue::Null)
    }

    fn visit_some<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<CypherValue, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<CypherValue, E> {
        Ok(CypherValue::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<CypherValue, E> {
        Ok(CypherValue::Int(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<CypherValue, E> {
        i64::try_from(value)
            .map(CypherValue::Int)
            .map_err(|_| E::custom(Error::at(&self.0.to_string(), INTEGER_OUT_OF_RANGE)))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<CypherValue, E> {
        if value.is_finite() {
            Ok(CypherValue::Float(value))
        } else {
            Err(E::custom(Error::at(
                &self.0.to_string(),
                "expected finite number",
            )))
        }
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<CypherValue, E> {
        Ok(CypherValue::Str(value.to_string()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<CypherValue, E> {
        Ok(CypherValue::Str(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<CypherValue, A::Error> {
        let mut items = Vec::new();
        while let Some(item) =
            seq.next_element_seed(MirrorSeed(Path::Index(&self.0, items.len())))?
        {
            items.push(item);
        }
        Ok(CypherValue::List(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<CypherValue, A::Error> {
        let mut entries = IndexMap::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value_seed(MirrorSeed(Path::Key(&self.0, &key)))?;
            entries.insert(key, value);
        }
        Ok(CypherValue::Map(entries))
    }
}

/// Apply the v2 rules to a mirror, in place: an object with a string
/// `__type` member decodes through the v2 reader, every other container
/// keeps its entries, each reinterpreted.
fn reinterpret(value: CypherValue, path: Path<'_>) -> Result<CypherValue, Error> {
    match value {
        CypherValue::List(mut items) => {
            for (index, item) in items.iter_mut().enumerate() {
                let mirror = std::mem::replace(item, CypherValue::Null);
                *item = reinterpret(mirror, Path::Index(&path, index))?;
            }
            Ok(CypherValue::List(items))
        }
        CypherValue::Map(entries) if matches!(entries.get(TAG), Some(CypherValue::Str(_))) => {
            let object = JsonValue::Object(mirror_object(entries));
            try_json_to_cypher_value_v2(&object).map_err(|error| {
                let below = error
                    .path
                    .strip_prefix(ROOT)
                    .expect("the v2 reader names every path from its root");
                Error::at(&format!("{path}{below}"), error.message)
            })
        }
        CypherValue::Map(mut entries) => {
            for (key, entry) in entries.iter_mut() {
                let mirror = std::mem::replace(entry, CypherValue::Null);
                *entry = reinterpret(mirror, Path::Key(&path, key))?;
            }
            Ok(CypherValue::Map(entries))
        }
        scalar => Ok(scalar),
    }
}

/// A mirror object back as the JSON it was read from.
fn mirror_object(entries: IndexMap<String, CypherValue>) -> JsonMap<String, JsonValue> {
    entries
        .into_iter()
        .map(|(key, value)| (key, mirror_json(value)))
        .collect()
}

/// A mirror value back as the JSON it was read from — a mirror holds only
/// the JSON shapes, each with one spelling.
fn mirror_json(value: CypherValue) -> JsonValue {
    match value {
        CypherValue::Null => JsonValue::Null,
        CypherValue::Bool(value) => JsonValue::Bool(value),
        CypherValue::Int(value) => JsonValue::Number(value.into()),
        CypherValue::Float(value) => {
            JsonValue::Number(Number::from_f64(value).expect("a mirror float was read finite"))
        }
        CypherValue::Str(value) => JsonValue::String(value),
        CypherValue::List(items) => JsonValue::Array(items.into_iter().map(mirror_json).collect()),
        CypherValue::Map(entries) => JsonValue::Object(mirror_object(entries)),
        other => unreachable!("a mirror holds only JSON shapes, not {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The stream decodes every value as the v2 reader does — tagged
    /// values in any member order, the `map` escape, maps that merely hold
    /// `__type`, nested lists — and fails where it fails, on the same path.
    #[test]
    fn the_stream_answers_as_the_v2_reader() {
        let corpus = [
            json!(null),
            json!([1, -2, 2.5, "s", true, null, [], {}]),
            json!({"a": [1, {"b": 2.0}], "c": "x"}),
            json!({"__type": "point", "srid": 7203, "x": 1, "y": 2.5}),
            json!({"x": 1, "y": 2.5, "srid": 7203, "__type": "point"}),
            json!({"__type": "map", "value": {"__type": "point", "x": 1}}),
            json!({"value": {"__type": "point", "x": 1}, "__type": "map"}),
            json!({"__type": "date", "value": "2024-03-14"}),
            json!({"__type": "nope", "x": [1, {"__type": "date", "value": "2024-03-14"}]}),
            json!({"__type": 3, "x": {"__type": "date", "value": "2024-03-14"}}),
            json!({"__type": "uuid", "value": "123e4567-e89b-12d3-a456-426614174000"}),
            json!({"list": [{"__type": "date", "value": "2024-03-14"}]}),
            json!({"a": 1, "a": 2}),
            json!({"profile": {"history": [0, {"__type": "point", "srid": 7203, "x": 1}]}}),
            json!({"__type": "map", "value": {"a": 1}, "extra": 2}),
            json!([{"__type": "map", "value": []}]),
            json!({"n": u64::MAX}),
        ];
        for json in corpus {
            let text = json.to_string();
            let streamed = serde_json::from_str::<CypherValue>(&text).map_err(|e| e.to_string());
            let read = try_json_to_cypher_value_v2(&json).map_err(|e| e.to_string());
            match (&streamed, &read) {
                (Ok(streamed), Ok(read)) => assert_eq!(streamed, read, "{text}"),
                (Err(streamed), Err(read)) => {
                    assert!(
                        streamed.starts_with(read.as_str()),
                        "{text}: {streamed} vs {read}"
                    )
                }
                _ => panic!("{text}: streamed {streamed:?}, read {read:?}"),
            }
            // Off a JSON tree no position is appended: the reader's text.
            let from_tree = serde_json::from_value::<CypherValue>(json).map_err(|e| e.to_string());
            assert_eq!(from_tree, read, "{text}");
        }
    }

    /// An integer past `i64` is refused where the stream reads it, naming
    /// its JSON path — inside a tagged object or the `map` escape too,
    /// where the tree reader named the decoded path or the tag's own text.
    #[test]
    fn an_integer_past_i64_is_refused_at_its_json_path() {
        for (json, path) in [
            (
                json!({"__type": "map", "value": {"count": u64::MAX}}),
                "$.value.count",
            ),
            (
                json!({"__type": "point", "srid": u64::MAX, "x": 1, "y": 2}),
                "$.srid",
            ),
        ] {
            assert!(try_json_to_cypher_value_v2(&json).is_err(), "{json}");
            let refused = serde_json::from_value::<CypherValue>(json).unwrap_err();
            assert_eq!(
                refused.to_string(),
                format!("{path}: {INTEGER_OUT_OF_RANGE}")
            );
        }
    }

    /// Every value the writer spells reads back through the stream.
    #[test]
    fn the_writer_round_trips_through_the_stream() {
        let value = try_json_to_cypher_value_v2(&json!({
            "place": {"__type": "point", "srid": 7203, "x": 1.5, "y": -2.25},
            "when": [{"__type": "date", "value": "2024-03-14"}],
            "user": {"__type": "map", "value": {"__type": "data", "n": 1}},
        }))
        .unwrap();
        let text = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<CypherValue>(&text).unwrap(), value);
    }
}
