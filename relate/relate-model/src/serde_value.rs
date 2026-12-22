//! Serialization/deserialization support for CypherValue.
//!
//! Converts CypherValue to/from serde_json::Value for JSON persistence.
//! The writer lives in [`encode`], the reader in [`decode`] — run on a
//! deserializer's stream by [`stream`] for the `Deserialize` impl; this
//! module holds the two serde impls that bridge them and the public paths
//! every consumer reaches the family through.

mod decode;
mod encode;
mod integer_tokens;
mod stream;
#[cfg(test)]
mod tests;
mod vector;
#[cfg(test)]
mod vector_tests;

pub use crate::offset::{format_numeric_offset, parse_numeric_offset};
pub use decode::{
    try_json_entries_to_props_legacy, try_json_entries_to_props_v2, try_json_to_cypher_value,
    try_json_to_cypher_value_legacy, try_json_to_cypher_value_v2, try_json_to_param_value,
    try_json_to_props, try_json_to_props_legacy, try_json_to_props_v2,
};
pub use integer_tokens::{check_integer_tokens, INTEGER_OUT_OF_RANGE};
/// The FLOAT32 case of [`VectorCoordKind::is_exact`] — one owner (the
/// kind's own predicate), plus this one spelling of the documented
/// `relate_model::serde_value::float32_exact` path.
pub fn float32_exact(f: f64) -> bool {
    VectorCoordKind::Float32.is_exact(f)
}
pub use encode::{cypher_value_to_json, props_to_json};

/// An invalid persistence value, with a JSON path to the offending
/// member — the ONE error type the persistence reader and writer share
/// (the function name carries the direction). `EncodeError` and
/// `DecodeError` are its documented historical spellings, alive as
/// aliases so every existing path keeps compiling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// The JSON path to the offending member, starting at `$`.
    pub path: String,
    pub message: String,
}

impl Error {
    /// The one constructor both directions call.
    pub fn at(path: &str, message: impl Into<String>) -> Error {
        Error {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for Error {}

pub type EncodeError = Error;
pub type DecodeError = Error;

use crate::value::{CypherValue, VectorCoordKind};

impl serde::Serialize for CypherValue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let json = cypher_value_to_json(self).map_err(serde::ser::Error::custom)?;
        json.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for CypherValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        stream::deserialize(deserializer)
    }
}
