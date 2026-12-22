//! The checkpoint manifest (ADR-0086): the one bounded JSON metadata object
//! every snapshot publishes last. The struct and its field decoders live
//! here; the Parquet codec's manifest *validation* stays with the codec.

use serde::{de::Error as _, Deserialize, Deserializer, Serialize};

use relate_engine_api::{EngineIds, LOCAL_WRITE_ENGINE, MEMORY_QUERY_ENGINE};

use crate::snapshot;
use crate::SnapshotCodecKind;

fn default_query_engine() -> String {
    MEMORY_QUERY_ENGINE.to_owned()
}

fn default_write_engine() -> String {
    LOCAL_WRITE_ENGINE.to_owned()
}

/// Checkpoint metadata. A v4 manifest may select one immutable
/// `ontology/<128-bit-hex>.json` object holding the store's ontology
/// document (ADR-0120 §5).
///
/// The legacy ADR-0092 `pull_identity_path` selector is gone (ADR-0158:
/// never written or read anymore). A key still present in an old manifest
/// is ignored on read — unknown JSON fields are ignored, so old manifests
/// open unchanged — and dropped on the next write, which changes nothing
/// on disk because no manifest this code wrote ever carried it.
///
/// # Example
/// ```
/// use relate_storage::{Manifest, SnapshotCodecKind};
/// let legacy: Manifest = serde_json::from_str(
///     r#"{"format_version":3,"next_node_id":0,"next_rel_id":0}"#
/// ).unwrap();
/// assert!(legacy.ontology_path.is_none());
/// assert_eq!(legacy.codec, SnapshotCodecKind::Parquet);
/// // The ADR-0092 selector is gone: an old manifest's key is ignored.
/// let old: Manifest = serde_json::from_str(
///     r#"{"format_version":3,"next_node_id":0,"next_rel_id":0,
///         "pull_identity_path":"pull-identity/0123456789abcdef0123456789abcdef.json"}"#
/// ).unwrap();
/// assert_eq!(old.format_version, 3);
/// assert!(old.ontology_path.is_none());
/// let with_ontology: Manifest = serde_json::from_str(
///     r#"{"format_version":4,"next_node_id":0,"next_rel_id":0,
///         "ontology_path":"ontology/0123456789abcdef0123456789abcdef.json"}"#
/// ).unwrap();
/// assert!(with_ontology.ontology_path.is_some());
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format_version: u32,
    pub next_node_id: i64,
    pub next_rel_id: i64,
    #[serde(default)]
    pub checkpoint_lsn: u64,
    #[serde(default)]
    pub commit_ts: u64,
    #[serde(default)]
    pub node_parts: Vec<snapshot::ShardPart>,
    #[serde(default)]
    pub rel_parts: Vec<snapshot::ShardPart>,
    #[serde(default)]
    pub bytes_per_node: f64,
    #[serde(default)]
    pub bytes_per_rel: f64,
    /// Snapshot codec. Absent on pre-ADR-0050 directories means parquet.
    #[serde(default = "SnapshotCodecKind::absent")]
    pub codec: SnapshotCodecKind,
    /// Named `(label, property)` catalog entries (ADR-0040).
    #[serde(default)]
    pub indexes: Vec<relate_catalog::IndexDef>,
    /// Constraint catalog entries enforced after recovery.
    #[serde(default)]
    pub constraints: Vec<relate_catalog::ConstraintDef>,
    /// Typed SHOW metadata at this checkpoint cut (ADR-0095). Absent in
    /// earlier manifests; the historical empty theater is used then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "deserialize_checkpoint_theater")]
    pub theater: Option<relate_engine_api::CheckpointTheater>,
    /// The store's ontology document object, an immutable
    /// `ontology/<128-bit-hex>.json` (ADR-0120 §5). Written only at
    /// `format_version` 4; absent means the store holds no ontology.
    #[serde(
        default,
        deserialize_with = "deserialize_nonempty_selector",
        skip_serializing_if = "Option::is_none"
    )]
    pub ontology_path: Option<String>,
    /// Query engine that wrote this checkpoint. Absent on stores written
    /// before engines were named, which open as the in-memory engine.
    #[serde(default = "default_query_engine")]
    pub query_engine: String,
    /// Write engine that wrote this checkpoint. Absent means the local engine.
    #[serde(default = "default_write_engine")]
    pub write_engine: String,
}

impl Manifest {
    /// An empty manifest at checkpoint LSN 0 with no shard parts, catalog
    /// entries, theater, or ontology document.
    #[cfg_attr(not(parquet_codec), allow(dead_code))]
    pub(crate) fn empty(codec: SnapshotCodecKind) -> Self {
        Self {
            format_version: crate::version::manifest::version_for_write(
                false,
                codec.writes_wide_parts(),
            ),
            next_node_id: 0,
            next_rel_id: 0,
            checkpoint_lsn: 0,
            commit_ts: 0,
            node_parts: Vec::new(),
            rel_parts: Vec::new(),
            bytes_per_node: 0.0,
            bytes_per_rel: 0.0,
            codec,
            indexes: Vec::new(),
            constraints: Vec::new(),
            theater: None,
            ontology_path: None,
            query_engine: relate_engine_api::MEMORY_QUERY_ENGINE.to_owned(),
            write_engine: relate_engine_api::LOCAL_WRITE_ENGINE.to_owned(),
        }
    }
}

/// Refuse a manifest whose engine ids are not the engines this process
/// opens. A missing id has already defaulted to the historical pair.
pub(crate) fn reject_foreign_engine(query: &str, write: &str) -> relate_core::Result<()> {
    if EngineIds::parse(query, write).is_none() {
        return Err(relate_core::Error::storage(format!(
            "store was written by query engine {query} and write engine {write}, not {MEMORY_QUERY_ENGINE} and {LOCAL_WRITE_ENGINE}"
        )));
    }
    Ok(())
}

pub(crate) fn deserialize_checkpoint_theater<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<relate_engine_api::CheckpointTheater>, D::Error>
where
    D: Deserializer<'de>,
{
    // An omitted field is a legacy snapshot. Explicit null is damaged schema,
    // not permission to silently discard checkpointed enforcement.
    relate_engine_api::CheckpointTheater::deserialize(deserializer).map(Some)
}

/// The one selector-field decoder (ADR-0120 §5): serde's `Option<String>`
/// treats an explicit null like an omitted field, but only an *omitted*
/// selector may encode the no-selection state its absence stands for — an
/// explicit null or empty string is damaged schema, not permission to
/// silently discard the selection.
fn deserialize_nonempty_selector<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let path = String::deserialize(deserializer)?;
    if path.is_empty() {
        return Err(D::Error::custom("manifest path selector must be nonempty"));
    }
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_manifest_reads_as_the_historical_engines() {
        let manifest: Manifest =
            serde_json::from_str(r#"{"format_version":3,"next_node_id":0,"next_rel_id":0}"#)
                .unwrap();
        assert!(reject_foreign_engine(&manifest.query_engine, &manifest.write_engine).is_ok());
        assert_eq!(manifest.query_engine, MEMORY_QUERY_ENGINE);
        assert_eq!(manifest.write_engine, LOCAL_WRITE_ENGINE);
    }

    #[test]
    fn a_different_engine_id_is_refused() {
        let manifest: Manifest = serde_json::from_str(
            r#"{"format_version":3,"next_node_id":0,"next_rel_id":0,"query_engine":"paged","write_engine":"local"}"#,
        )
        .unwrap();
        assert!(reject_foreign_engine(&manifest.query_engine, &manifest.write_engine).is_err());
    }
}
