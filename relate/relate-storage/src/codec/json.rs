//! Relate GraphData snapshot (`graph.json` full rewrite). ADR-0050.

use relate_core::{Error, Result};
use relate_engine_api::{CheckpointTheater, GraphExport};
#[cfg(test)]
use relate_executor::Graph;
use serde::Serialize;

use super::catalog;
use super::model::{NodeRow, RelRow};
use super::{Envelope, SnapshotCodecKind};
use crate::snapshot::{object_exists, put_object, LoadedSnapshot};
use crate::StoreTarget;

pub const GRAPH_JSON: &str = "graph.json";

/// The streaming read side: rows decode and install as the arrays parse
/// (ADR-0555's bounded slices, ADR-0664's open peak). The struct below is
/// the write side only.
mod load;

/// The write side of `graph.json` — one full-rewrite serialization of the
/// snapshot. The read side ([`load`]) never materializes this struct; it
/// streams the arrays into the graph, so a field's read-side grammar
/// lives in the load's visitor. Every field is what a dump always
/// carries: the marker and the theater are the plain values, never an
/// absent-marker `Option` the reader owns the policy for.
#[derive(Serialize)]
struct GraphData {
    value_encoding: u64,
    checkpoint_lsn: u64,
    commit_ts: u64,
    nodes: Vec<NodeRow>,
    relationships: Vec<RelRow>,
    indexes: Vec<super::catalog::JsonIndex>,
    constraints: Vec<super::catalog::JsonConstraint>,
    theater: CheckpointTheater,
    next_node_id: i64,
    next_rel_id: i64,
    graph_type: Option<String>,
    read_only: bool,
    /// The inline ontology document (ADR-0120 §6). Written at
    /// [`crate::version::value_encoding::ONTOLOGY_VERSION`] (or
    /// `UUID_VERSION`, when the content also crossed a UUID, ADR-0747);
    /// absent means the store holds no ontology.
    /// Opaque to storage: kept verbatim, validated elsewhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    ontology: Option<String>,
}

pub fn dump(
    target: &StoreTarget,
    cut: &crate::codec::cut::CheckpointCut<'_>,
) -> Result<crate::version::PublishedMarker> {
    let ontology = cut.ontology_document();
    let theater = cut.checkpoint_theater_for_write()?;
    let (data, marker) = graph_to_data(cut, cut.lsn(), cut.snapshot_ts(), theater, ontology)?;
    let body = serde_json::to_vec(&data).map_err(|e| Error::storage(e.to_string()))?;
    put_object(target, GRAPH_JSON, &body)?;
    let envelope = Envelope {
        codec: SnapshotCodecKind::Json,
        checkpoint_lsn: cut.lsn(),
        commit_ts: cut.snapshot_ts(),
        query_engine: relate_engine_api::MEMORY_QUERY_ENGINE.to_owned(),
        write_engine: relate_engine_api::LOCAL_WRITE_ENGINE.to_owned(),
    };
    let env_bytes =
        serde_json::to_vec_pretty(&envelope).map_err(|e| Error::storage(e.to_string()))?;
    put_object(target, crate::snapshot::MANIFEST_JSON, &env_bytes)?;
    // The shared checkpoint tail (ADR-0481 §4/§5): the mirror publishes
    // after the envelope it reflects.
    crate::schema_files::finish_checkpoint(target, cut, ontology)?;
    Ok(marker)
}

fn graph_to_data(
    graph: &dyn relate_engine_api::GraphExport,
    checkpoint_lsn: u64,
    snapshot_ts: u64,
    theater: CheckpointTheater,
    ontology: Option<&str>,
) -> Result<(GraphData, crate::version::PublishedMarker)> {
    let contents = super::model::SnapshotContents::from_graph(graph, snapshot_ts)?;
    // The graph type rides the one wire carrier (the catalog) rather
    // than being re-specified from `contents` beside it.
    let catalog::CatalogWire {
        indexes,
        constraints,
        graph_type,
    } = catalog::to_json(&contents, &theater);
    let nodes = contents
        .nodes
        .iter()
        .map(NodeRow::encode)
        .collect::<Result<Vec<_>>>()?;
    let relationships = contents
        .relationships
        .iter()
        .map(RelRow::encode)
        .collect::<Result<Vec<_>>>()?;
    // The format follows the content (ADR-0120 §8, ADR-0747) — the one
    // write-marker derivation, on the row model. The derived fact
    // travels once, as the typed marker the dump reports.
    let marker = contents.write_version(ontology.is_some());
    let data = GraphData {
        value_encoding: marker,
        checkpoint_lsn,
        commit_ts: snapshot_ts,
        nodes,
        relationships,
        indexes,
        constraints,
        theater,
        next_node_id: contents.next_node_id,
        next_rel_id: contents.next_rel_id,
        graph_type,
        read_only: false,
        ontology: ontology.map(str::to_owned),
    };
    Ok((data, crate::version::PublishedMarker::ValueEncoding(marker)))
}

#[cfg(test)]
pub fn load(target: &StoreTarget) -> Result<Graph> {
    Ok(load_with_checkpoint_lsn::<Graph>(target)?.graph)
}

pub(crate) use load::PublishedStamp;

/// Load the snapshot and the checkpoint LSN, preferring the authoritative
/// embedded stamp in `graph.json` when present (falling back to the
/// envelope metadata for legacy stores), reporting the decoded
/// `value_encoding` marker (ADR-0127 Decision 2) and the inline ontology
/// document (ADR-0120 §6; `None` when the store holds none). `graph.json`
/// is read exactly once; its rows decode and install as the arrays parse
/// ([`load`]). The LSN is 0 when no manifest exists yet.
pub(crate) fn load_with_checkpoint_lsn<G: relate_engine_api::SnapshotGraph>(
    target: &StoreTarget,
) -> Result<LoadedSnapshot<G>> {
    let (envelope_commit_ts, envelope_checkpoint_lsn) = envelope_meta(target)?;
    if !object_exists(target, GRAPH_JSON)? {
        return Ok(LoadedSnapshot::empty(envelope_checkpoint_lsn));
    }
    let bytes = crate::snapshot::get_object(target, GRAPH_JSON)?;
    let text = String::from_utf8(bytes).map_err(|e| Error::storage(e.to_string()))?;
    if text.trim().is_empty() {
        return Ok(LoadedSnapshot::empty(envelope_checkpoint_lsn));
    }
    let loaded = load_text::<G>(&text, envelope_commit_ts, envelope_checkpoint_lsn)?;
    Ok(LoadedSnapshot::loaded(
        loaded.graph,
        loaded.checkpoint_lsn,
        loaded.ontology,
        loaded.marker,
    ))
}

/// A text-level load's result — the same facts
/// [`LoadedSnapshot`](crate::snapshot::LoadedSnapshot) names, named here
/// too instead of an order-dependent tuple.
struct LoadedText<G> {
    graph: G,
    ontology: Option<String>,
    marker: crate::version::SnapshotMarker,
    checkpoint_lsn: u64,
}

/// The text-level load every JSON read goes through — the store entry
/// above after reading `graph.json`, and the crafted-read tests on their
/// own texts — so the sequence a test pins is exactly the sequence an
/// open runs: the preflight, the resolve gate, the streaming install,
/// and the one refusal mapping.
fn load_text<G: relate_engine_api::SnapshotGraph>(
    text: &str,
    envelope_commit_ts: Option<u64>,
    envelope_checkpoint_lsn: u64,
) -> Result<LoadedText<G>> {
    use crate::version::value_encoding;
    // The gate (ADR-0114 Decision 2, the marker gate): the preflight probe
    // reads the value encoding the rows decode with — strict, so an
    // explicit null or non-integer marker refuses where the derived reader
    // refused it — and the ontology-presence flag resolve needs, from a
    // no-allocation skip scan. The streaming pass decodes its rows
    // mid-parse, so the encoding cannot wait for the meta field's
    // position in the text. A gate refusal is immediate: the marker gates
    // everything else, so a broken marker names itself even when a later
    // field is broken too — where the reader this replaced reported
    // whichever defect came first in the text.
    let probe = serde_json::from_str::<load::Preflight>(text).map_err(parse_failure)?;
    // The registry's per-subsystem gate normalizes the absent marker to
    // encoding 1, the legacy property codec — the default the registry's
    // one resolve applies — and rejects an unreadable store with the one
    // unsupported-version error (ADR-0127 Decision 2). The gate classifies
    // against the content the body carries (ADR-0120 §8), and the legacy
    // subsystem is named at the gate.
    let (encoding, marker) = value_encoding::resolve(
        probe.value_encoding,
        value_encoding::ABSENT,
        probe.has_ontology(),
    )?;
    // When graph.json carries checkpoint_lsn and commit_ts, they are
    // authoritative for the snapshot (published atomically with the graph
    // body). Legacy stores without them fall back to the envelope metadata.
    let (commit_ts, checkpoint_lsn) = match probe.stamp()? {
        Some(stamp) => (
            crate::codec::envelope_commit_ts(stamp.commit_ts)?,
            stamp.checkpoint_lsn,
        ),
        None => (envelope_commit_ts, envelope_checkpoint_lsn),
    };
    // Rows decode and install as the arrays parse (ADR-0555's bounded
    // slices): the open holds the text and one staged slice, never the
    // parsed GraphData and the decoded rows over again. The resolved
    // marker owns the refusal mapping's attribution — one classified
    // fact, consumed once.
    let (graph, ontology) = load::stream_into_graph::<G>(text, encoding, commit_ts)
        .map_err(|stream| stream.into_error(marker))?;
    Ok(LoadedText {
        graph,
        ontology,
        marker,
        checkpoint_lsn,
    })
}

/// The parse-failure wrap: the storage error the derived reader produced.
/// Attribution to a legacy store rides the resolved marker the caller
/// already holds ([`load_text`]'s `into_error`), never a second
/// classification here.
fn parse_failure(error: serde_json::Error) -> Error {
    Error::storage(format!("failed to parse graph JSON: {error}"))
}

pub(crate) fn envelope_meta(target: &StoreTarget) -> Result<(Option<u64>, u64)> {
    let Some(env) = crate::codec::read_envelope(target)? else {
        return Ok((None, 0));
    };
    env.envelope_meta()
}

pub fn snapshot_data_bytes(target: &StoreTarget) -> Result<u64> {
    // The one size-accounting policy over this codec's objects (see
    // `snapshot::sum_object_bytes`).
    crate::snapshot::sum_object_bytes(target, SnapshotCodecKind::Json.checkpoint_objects())
}

pub(crate) fn has_published_snapshot(target: &StoreTarget) -> Result<bool> {
    for name in SnapshotCodecKind::Json.checkpoint_objects() {
        if object_exists(target, name)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Probe `graph.json` for its embedded checkpoint stamp without decoding rows.
/// Corrupt UTF-8, malformed JSON, or invalid stamp pairs propagate as errors;
/// an absent `graph.json` or legacy file without embedded stamp returns `Ok(None)`.
pub(crate) fn probe_published(target: &StoreTarget) -> Result<Option<PublishedStamp>> {
    if !object_exists(target, GRAPH_JSON)? {
        return Ok(None);
    }
    let bytes = crate::snapshot::get_object(target, GRAPH_JSON)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| Error::storage(format!("corrupt graph.json UTF-8: {e}")))?;
    let probe = serde_json::from_str::<load::Preflight>(text).map_err(parse_failure)?;
    probe.stamp()
}

pub(crate) fn published_checkpoint_lsn(target: &StoreTarget) -> Result<Option<u64>> {
    if let Some(stamp) = probe_published(target)? {
        return Ok(Some(stamp.checkpoint_lsn));
    }
    super::classic_checkpoint_lsn(target)
}

#[cfg(test)]
#[path = "json/tests.rs"]
mod decoding_tests;
