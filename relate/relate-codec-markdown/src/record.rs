//! The markdown codec's state (ADR-0406 §2/§5, ADR-0460, ADR-0877): the
//! learned schema, the body-property configuration and the embeddings —
//! the keys it records in the store's sidecar beside the host's, so the
//! on-disk sidecar stays the one flat object an older engine wrote.

use std::collections::{BTreeMap, BTreeSet};

use relate_core::Result;
use relate_markdown as md;
use relate_model::folder_codec::CodecState;
use serde::{Deserialize, Serialize};

use super::MarkdownBodyProperties;

/// The generated/learned schema (ADR-0406 §2): descriptive, never
/// prescriptive — the vault stays authoritative and drift regenerates
/// it at the next checkpoint.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct LearnedSchema {
    /// Label → its key property name (the filename source).
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// The relationship-type vocabulary the frontmatter classification
    /// consults.
    #[serde(default)]
    pub rel_types: BTreeSet<String>,
    /// Files whose vault key was a case-only duplicate and folded to
    /// the first spelling (ADR-0406 §2) — the load's warning record;
    /// the loser file is deleted at the next checkpoint.
    #[serde(default)]
    pub folded_keys: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EmbeddingKey {
    pub vault_key: String,
    pub property: String,
}

impl EmbeddingKey {
    pub fn new(vault_key: impl Into<String>, property: impl Into<String>) -> Self {
        Self {
            vault_key: vault_key.into(),
            property: property.into(),
        }
    }

    pub fn parse(raw: &str) -> std::result::Result<Self, String> {
        let Some((vault_key, property)) = raw.split_once('#') else {
            return Err(format!("malformed embedding key '{raw}'"));
        };
        if vault_key.is_empty() || property.is_empty() {
            return Err(format!("malformed embedding key '{raw}'"));
        }
        Ok(Self::new(vault_key, property))
    }
}

impl std::fmt::Display for EmbeddingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}#{}", self.vault_key, self.property)
    }
}

impl Serialize for EmbeddingKey {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for EmbeddingKey {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// The markdown codec's own sidecar keys.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct MarkdownRecord {
    #[serde(default)]
    pub learned: LearnedSchema,
    /// The body-property configuration (ADR-0460): the ordered default
    /// list plus per-label overrides. Store configuration, not learned
    /// schema — recorded at every checkpoint, replaced only by an
    /// explicit open-time config; an omitted field is the legacy
    /// single-property `body` form.
    #[serde(default, skip_serializing_if = "MarkdownBodyProperties::is_default")]
    pub bodies: MarkdownBodyProperties,
    /// Embeddings (vector-indexed properties), keyed `"<vault key>#<property>"`.
    #[serde(default)]
    pub embeddings: BTreeMap<EmbeddingKey, serde_json::Value>,
}

impl MarkdownRecord {
    /// The record the codec's state holds — the empty record for a
    /// store with no sidecar yet. A state that does not parse is a
    /// corrupt sidecar, refused.
    pub fn of(state: &CodecState) -> Result<Self> {
        serde_json::from_value(serde_json::Value::Object(state.0.clone()))
            .map_err(|e| md::vault_error(format!("the sidecar's markdown record: {e}")))
    }

    /// The record as the codec's state.
    pub fn into_state(self) -> CodecState {
        let Ok(serde_json::Value::Object(map)) = serde_json::to_value(self) else {
            unreachable!("the markdown record, a struct of plain fields, serializes to an object")
        };
        CodecState(map)
    }
}
