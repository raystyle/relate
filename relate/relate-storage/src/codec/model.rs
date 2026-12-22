//! Logical snapshot contents and the row model shared by the checkpoint
//! codecs.
//!
//! Each codec still writes its own bytes (ADR-0050): JSON a full `graph.json`,
//! Vortex row shards, Parquet id-window shards. These structs are the
//! in-memory field lists and wire rows the codecs share before encoding,
//! and the load-side policies they share after decoding: the staged
//! install run ([`Staged`], ADR-0555's bounded batches) and the one
//! load tail ([`seal_loaded`]) the row-model loads close through.

use relate_catalog::{ConstraintDef, IndexDef};
use relate_core::{Node, Relationship, Result};
use serde::{Deserialize, Serialize};

use super::catalog::{self, CatalogWire};
use super::convert::{props_from_cypher_json, props_to_cypher_json};
use crate::storage_context;
use relate_core::Error;
use relate_engine_api::{CheckpointTheater, SnapshotGraph};

/// Refuse a dump whose next-id counters went negative — the one spelling
/// both the write side ([`SnapshotContents::from_graph`]) and the read side
/// ([`SnapshotRows::into_graph`]) consult.
pub(crate) fn ensure_dump_ids(next_node_id: i64, next_rel_id: i64) -> Result<()> {
    if next_node_id < 0 || next_rel_id < 0 {
        return Err(Error::storage("snapshot has unsupported next ID"));
    }
    Ok(())
}

/// Refuse a dump whose shape cannot round-trip: an exhausted snapshot
/// timestamp or a negative next-id counter — the one spelling every
/// writer consults through [`SnapshotContents::from_graph`] (the
/// sharded Parquet writer re-consults it ahead of creating any shard);
/// [`SnapshotRows::into_graph`] re-consults the id half on the read
/// side.
pub(crate) fn ensure_dump_shape(
    snapshot_ts: u64,
    next_node_id: i64,
    next_rel_id: i64,
) -> Result<()> {
    if snapshot_ts == u64::MAX {
        return Err(Error::storage("snapshot timestamp exhausted"));
    }
    ensure_dump_ids(next_node_id, next_rel_id)
}

pub(crate) struct SnapshotContents {
    pub nodes: Vec<Node>,
    pub relationships: Vec<Relationship>,
    pub indexes: Vec<IndexDef>,
    pub constraints: Vec<ConstraintDef>,
    pub graph_type: Option<String>,
    pub next_node_id: i64,
    pub next_rel_id: i64,
}

impl SnapshotContents {
    /// Every node and relationship visible at `snapshot_ts`, plus catalog
    /// fields. Node order follows `all_node_ids_at`. The dump
    /// preconditions — a usable snapshot timestamp and non-negative
    /// next ids — are refused here through [`ensure_dump_shape`], the one
    /// guard every writer consults (the sharded and markdown writers call
    /// it on their own dump paths too).
    pub(crate) fn from_graph(
        graph: &dyn relate_engine_api::GraphExport,
        snapshot_ts: u64,
    ) -> Result<Self> {
        ensure_dump_shape(snapshot_ts, graph.next_node_id(), graph.next_rel_id())?;
        Ok(Self {
            nodes: Self::nodes_in(graph, snapshot_ts, &graph.all_node_ids_at(snapshot_ts))?,
            relationships: Self::rels_in(graph, snapshot_ts, &graph.all_rel_ids_at(snapshot_ts))?,
            indexes: graph.named_indexes(),
            constraints: graph.named_constraints(),
            graph_type: graph.graph_type_spec()?,
            next_node_id: graph.next_node_id(),
            next_rel_id: graph.next_rel_id(),
        })
    }

    /// The `value_encoding` marker a checkpoint of these rows stamps —
    /// the ONE derivation of the write-marker policy (ADR-0747), beside
    /// the rows it reads: format follows content, a crossed UUID
    /// outranking the ontology dimension. The boundary names exactly the
    /// facts the derivation reads (the ontology dimension as one bool,
    /// `current_for`'s own shape; the uuid dimension asked here). Every
    /// codec dump consults this and reports the result up its dump entry,
    /// so a caller that must name the published marker records the fact,
    /// never a re-spelled pair or a second walk.
    pub(crate) fn write_version(&self, has_ontology: bool) -> u64 {
        // The uuid half of the content facts, asked here so the pair has
        // exactly one reader (ADR-0747): `relate_core::crosses_uuid` —
        // the kind-presence fold over the depth walk's own container
        // enumeration — over every row's properties.
        let any_row = |crosses: fn(&relate_core::Value) -> bool| {
            let crosses_row =
                |props: &relate_core::PropertyMap| props.iter().any(|(_, v)| crosses(v));
            self.nodes.iter().any(|n| crosses_row(n.properties()))
                || self
                    .relationships
                    .iter()
                    .any(|r| crosses_row(r.properties()))
        };
        let has_uuid = any_row(relate_core::crosses_uuid);
        // The bytes half (ADR-0915), the same fold over the same rows.
        let has_bytes = any_row(relate_core::crosses_bytes);
        crate::version::value_encoding::version_for_write(
            crate::version::value_encoding::WriteContent {
                has_ontology,
                has_uuid,
                has_bytes,
            },
        )
    }

    /// Nodes for `ids`, ids the graph enumerated at `snapshot_ts`: an id
    /// with no node at that timestamp breaks the enumeration's contract and
    /// is refused, never skipped.
    pub(crate) fn nodes_in(
        graph: &dyn relate_engine_api::GraphExport,
        snapshot_ts: u64,
        ids: &[i64],
    ) -> Result<Vec<Node>> {
        rows_in(
            ids,
            "node",
            snapshot_ts,
            |id| graph.node_at(id, snapshot_ts),
            |n| relate_core::validate_persisted_id(n.id, "node ID"),
        )
    }

    /// Relationships for `ids`, under [`nodes_in`](Self::nodes_in)'s contract.
    pub(crate) fn rels_in(
        graph: &dyn relate_engine_api::GraphExport,
        snapshot_ts: u64,
        ids: &[i64],
    ) -> Result<Vec<Relationship>> {
        rows_in(
            ids,
            "relationship",
            snapshot_ts,
            |id| graph.rel_at(id, snapshot_ts),
            |r| {
                relate_core::validate_persisted_id(r.id, "relationship ID")?;
                relate_core::validate_persisted_id(r.start, "relationship start ID")?;
                relate_core::validate_persisted_id(r.end, "relationship end ID")
            },
        )
    }
}

/// The rows `read` returns for `ids`, each validated: the one
/// enumerate/refuse/validate loop behind `nodes_in` and `rels_in`. An id
/// `read` cannot return is refused, naming the `what` it was.
fn rows_in<T>(
    ids: &[i64],
    what: &str,
    snapshot_ts: u64,
    read: impl Fn(i64) -> Option<T>,
    validate: impl Fn(&T) -> Result<()>,
) -> Result<Vec<T>> {
    let mut rows = Vec::new();
    for id in ids {
        let Some(row) = read(*id) else {
            return Err(Error::storage(format!(
                "{what} {id} enumerated at snapshot {snapshot_ts} is not readable"
            )));
        };
        validate(&row)?;
        rows.push(row);
    }
    Ok(rows)
}

/// The decoded rows of a snapshot — the read side of the contents split.
/// The write side ([`SnapshotContents`]) also carries the catalog it read
/// from the graph; the read side takes the catalog as its decoded wire,
/// so a decoder never fabricates catalog fields it does not have.
pub(crate) struct SnapshotRows {
    pub(crate) nodes: Vec<Node>,
    pub(crate) relationships: Vec<Relationship>,
    pub(crate) next_node_id: i64,
    pub(crate) next_rel_id: i64,
}

/// Rows per install slice: one batch-sized run — the ceiling every
/// graph-install loop in the codec consults (ADR-0555's bounded
/// batches), so the load paths and the decoded-row tail share one
/// install policy.
pub(crate) const INSTALL_SLICE_ROWS: usize = 1024;

/// The read-only verdict every codec's load shares: a snapshot claiming
/// read-only is not a loadable one. One spelling of the message; each
/// codec refuses where its format carries the flag — the row-model loads
/// through [`SealTail::read_only`] at the tail, the Markdown codec before
/// its vault walk (wrapping it in its vault error).
pub(crate) const READ_ONLY_SNAPSHOT_REFUSED: &str = "read-only snapshot not supported";

/// The one staging policy every bounded load shares (ADR-0555): rows
/// stage into a buffer that installs once it reaches
/// [`INSTALL_SLICE_ROWS`] rows or its decoded-byte bound, and the
/// buffer's capacity survives the install. The JSON streaming loader
/// stages parsed rows against the row ceiling alone
/// ([`Staged::new_rows_only`], [`Staged::push_row`]); the Parquet load
/// stages each span worker's decoded batches against its byte bound
/// ([`Staged::new`], [`Staged::push`] — Parquet-only surface, gated with
/// the codec that uses it).
pub(crate) struct Staged<T, I> {
    rows: Vec<T>,
    bound: SliceBound,
    install: I,
}

enum SliceBound {
    Rows,
    #[cfg(parquet_codec)]
    Bytes {
        current: u64,
        limit: u64,
    },
}

impl SliceBound {
    #[cfg(parquet_codec)]
    fn add(&mut self, bytes: u64) {
        if let Self::Bytes { current, .. } = self {
            *current = current.saturating_add(bytes);
        }
    }

    fn at_bound(&self) -> bool {
        match *self {
            Self::Rows => false,
            #[cfg(parquet_codec)]
            Self::Bytes { current, limit } => current >= limit,
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Rows => {}
            #[cfg(parquet_codec)]
            Self::Bytes { current, .. } => *current = 0,
        }
    }
}

impl<T, I: Fn(&[T]) -> Result<()>> Staged<T, I> {
    #[cfg(parquet_codec)]
    pub(crate) fn new(slice_bytes: u64, install: I) -> Self {
        Self {
            rows: Vec::new(),
            bound: SliceBound::Bytes {
                current: 0,
                limit: slice_bytes,
            },
            install,
        }
    }

    pub(crate) fn new_rows_only(install: I) -> Self {
        Self {
            rows: Vec::new(),
            bound: SliceBound::Rows,
            install,
        }
    }

    #[cfg(parquet_codec)]
    pub(crate) fn push(&mut self, row: T, bytes: u64) -> Result<()> {
        self.bound.add(bytes);
        self.stage(row)
    }

    pub(crate) fn push_row(&mut self, row: T) -> Result<()> {
        self.stage(row)
    }

    fn at_bound(&self) -> bool {
        self.rows.len() >= INSTALL_SLICE_ROWS || self.bound.at_bound()
    }

    fn stage(&mut self, row: T) -> Result<()> {
        self.rows.push(row);
        if self.at_bound() {
            self.flush()?;
        }
        Ok(())
    }

    pub(crate) fn flush(&mut self) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        (self.install)(&self.rows)?;
        self.rows.clear();
        self.bound.reset();
        Ok(())
    }
}

/// Decoded row bytes per install slice: the memory cap a loader that
/// stages decoded rows layers on [`INSTALL_SLICE_ROWS`]. Such a loader
/// installs once its staged rows reach either bound, so a slice of wide
/// rows installs before it is a full row ceiling — the Parquet load's
/// workers each stage one slice beside their decode batch, not the batch
/// decoded over again.
#[cfg(parquet_codec)]
pub(crate) const INSTALL_SLICE_BYTES: u64 = 256 << 10;

/// The decoded-byte install bound in force: [`INSTALL_SLICE_BYTES`], or
/// a test's override.
#[cfg(parquet_codec)]
pub(crate) fn install_slice_bytes() -> u64 {
    #[cfg(test)]
    if let Some(bytes) = TEST_INSTALL_SLICE_BYTES.get() {
        return bytes;
    }
    INSTALL_SLICE_BYTES
}

#[cfg(all(parquet_codec, test))]
thread_local! {
    static TEST_INSTALL_SLICE_BYTES: std::cell::Cell<Option<u64>> =
        const { std::cell::Cell::new(None) };
}

/// Run `f` with the decoded-byte install bound at `bytes`.
#[cfg(all(parquet_codec, test))]
pub(crate) fn with_test_install_slice<T>(bytes: u64, f: impl FnOnce() -> T) -> T {
    crate::codec::with_test_override(&TEST_INSTALL_SLICE_BYTES, bytes, f)
}

impl SnapshotRows {
    /// Rebuild the in-memory graph from these rows — the decoded-row tail
    /// every codec that decodes into rows shares: each kind installs in
    /// bounded slices (the graph's bulk impl reads a slice in place, and
    /// the row order is kept, so the later row of an id still wins), then
    /// [`seal_loaded`] closes the load — id validation, next-id floors,
    /// the commit-timestamp floor, the catalog restore.
    pub(crate) fn into_graph<G: SnapshotGraph>(
        self,
        wire: CatalogWire,
        envelope_commit_ts: Option<u64>,
        theater: Option<CheckpointTheater>,
    ) -> Result<G> {
        let graph = G::default();
        for slice in self.nodes.chunks(INSTALL_SLICE_ROWS) {
            graph.load_checkpoint_nodes(slice)?;
        }
        for slice in self.relationships.chunks(INSTALL_SLICE_ROWS) {
            graph.load_checkpoint_rels(slice)?;
        }
        let rows = self.nodes.len() + self.relationships.len();
        seal_loaded(
            &graph,
            SealTail {
                next_node_id: self.next_node_id,
                next_rel_id: self.next_rel_id,
                loaded: rows > 0,
                // The decoded-row contents carry no read-only flag; the
                // JSON wire's field is the one carrier.
                read_only: false,
                wire,
                envelope_commit_ts,
                theater,
            },
        )?;
        Ok(graph)
    }
}

/// What a load tail closes a checkpoint load with — named fields, so the
/// two same-typed id floors and the two `Option`s cannot be swapped at a
/// call site.
pub(crate) struct SealTail {
    pub(crate) next_node_id: i64,
    pub(crate) next_rel_id: i64,
    /// Whether the load installed any row — the commit-timestamp floor's
    /// input.
    pub(crate) loaded: bool,
    /// Whether the snapshot claimed read-only — refused first, through
    /// the shared [`READ_ONLY_SNAPSHOT_REFUSED`] verdict.
    pub(crate) read_only: bool,
    pub(crate) wire: CatalogWire,
    pub(crate) envelope_commit_ts: Option<u64>,
    pub(crate) theater: Option<CheckpointTheater>,
}

/// Close out a checkpoint load after its row installs (ADR-0555's bounded
/// batches): the one tail the row-model loads run —
/// [`SnapshotRows::into_graph`] after its slice installs, the JSON
/// codec's streaming loader and the Markdown codec after the rows they
/// install — with the read-only refusal, dump-id validation, next-id
/// floors (raised, never lowered, over what the installed rows' ids
/// already bumped), the commit-timestamp floor, and the catalog restore
/// that finishes the restore phase. The native snapshot loader
/// (`snapshot/native/load.rs`) keeps its own tail: its manifest carries
/// no catalog wire, and it installs its indexes and constraints inline
/// between the steps; folding that span in spans its own change.
pub(crate) fn seal_loaded<G: SnapshotGraph>(graph: &G, tail: SealTail) -> Result<()> {
    if tail.read_only {
        return Err(Error::storage(READ_ONLY_SNAPSHOT_REFUSED));
    }
    ensure_dump_ids(tail.next_node_id, tail.next_rel_id)?;
    // The installers validate the identical ids (one pass per row type,
    // not two) and `fetch_max` every row id, so the bump only ever raises
    // the declared floor over what the rows already set.
    graph.bump_next_node_id(tail.next_node_id);
    graph.bump_next_rel_id(tail.next_rel_id);
    if let Some(ts) = tail.envelope_commit_ts {
        graph.set_commit_ts(ts);
    }
    crate::snapshot::ensure_commit_ts(graph, usize::from(tail.loaded));
    catalog::restore(graph, tail.wire, tail.theater)?;
    Ok(())
}

/// One serialized node row: the JSON codec writes them inside `graph.json`,
/// the Vortex codec as one encoded row per shard line. The field names are
/// the durable `graph.json` spelling, and both codecs encode and decode
/// through [`NodeRow::encode`] / [`NodeRow::decode`].
#[derive(Serialize, Deserialize)]
pub(crate) struct NodeRow {
    id: i64,
    labels: std::sync::Arc<Vec<String>>,
    properties: serde_json::Map<String, serde_json::Value>,
}

/// One serialized relationship row, on the same shared wire as [`NodeRow`].
#[derive(Serialize, Deserialize)]
pub(crate) struct RelRow {
    id: i64,
    #[serde(rename = "type")]
    rel_type: String,
    start_node: i64,
    end_node: i64,
    properties: serde_json::Map<String, serde_json::Value>,
}

impl NodeRow {
    pub(crate) fn encode(node: &Node) -> Result<Self> {
        Ok(Self {
            id: node.id,
            // The Arc clone is a refcount bump (serde's `rc` feature
            // carries Arc<T> through both directions) — the previous
            // spelling pre-cloned the Arc, so unwrap_or_clone's try_unwrap
            // could never win and every node's labels deep-copied per
            // checkpoint write.
            labels: std::sync::Arc::clone(node.labels_arc()),
            properties: props_to_cypher_json(node.properties())
                .map_err(|e| storage_context(e, format_args!("node {}", node.id)))?,
        })
    }

    pub(crate) fn decode(self, value_encoding: u64) -> Result<Node> {
        let properties = props_from_cypher_json(&self.properties, value_encoding)
            .map_err(|e| storage_context(e, format_args!("node {}", self.id)))?;
        Ok(Node::new(
            self.id,
            self.labels,
            relate_core::PropertyMap::share(properties),
        ))
    }
}

impl RelRow {
    pub(crate) fn encode(rel: &Relationship) -> Result<Self> {
        Ok(Self {
            id: rel.id,
            rel_type: rel.rel_type().to_string(),
            start_node: rel.start,
            end_node: rel.end,
            properties: props_to_cypher_json(rel.properties())
                .map_err(|e| storage_context(e, format_args!("relationship {}", rel.id)))?,
        })
    }

    pub(crate) fn decode(self, value_encoding: u64) -> Result<Relationship> {
        let properties = props_from_cypher_json(&self.properties, value_encoding)
            .map_err(|e| storage_context(e, format_args!("relationship {}", self.id)))?;
        Ok(Relationship::new(
            self.id,
            self.start_node,
            self.end_node,
            self.rel_type,
            relate_core::PropertyMap::share(properties),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::SnapshotContents;
    use crate::{checkpoint, load, memory_store_with_codec, SnapshotCodecKind};
    use relate_core::{Node, Relationship, Value};
    use relate_executor::Graph;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn tiny() -> Graph {
        let graph = Graph::default();
        let mut properties = BTreeMap::new();
        properties.insert("name".into(), Value::String("Ada".into()));
        graph
            .load_checkpoint_node(Node::new(
                1,
                Arc::new(vec!["Person".into()]),
                relate_core::PropertyMap::share(properties),
            ))
            .unwrap();
        graph
            .load_checkpoint_node(Node::new(
                2,
                Arc::new(vec!["Person".into()]),
                relate_core::PropertyMap::share(BTreeMap::new()),
            ))
            .unwrap();
        graph
            .load_checkpoint_rel(Relationship::new(
                1,
                1,
                2,
                "KNOWS".into(),
                relate_core::PropertyMap::share(BTreeMap::new()),
            ))
            .unwrap();
        graph.set_next_node_id(3);
        graph.set_next_rel_id(2);
        graph.set_commit_ts(1);
        graph
    }

    fn signature(
        graph: &dyn relate_engine_api::GraphImport,
    ) -> Vec<(i64, Vec<String>, i64, i64, String)> {
        let mut rows = Vec::new();
        for id in graph.all_node_ids_at(graph.commit_ts()) {
            let n = graph.node_at(id, graph.commit_ts()).unwrap();
            rows.push((n.id, n.labels().to_vec(), 0, 0, String::new()));
        }
        for id in graph.all_rel_ids_at(graph.commit_ts()) {
            let r = graph.rel_at(id, graph.commit_ts()).unwrap();
            rows.push((
                r.id,
                vec![r.rel_type().to_string()],
                r.start,
                r.end,
                "rel".into(),
            ));
        }
        rows
    }

    #[test]
    fn json_and_parquet_reload_the_same_nodes_and_rels() {
        let graph = tiny();
        let expected = SnapshotContents::from_graph(&graph, graph.commit_ts()).unwrap();
        assert_eq!(expected.nodes.len(), 2);
        assert_eq!(expected.relationships.len(), 1);

        let json = memory_store_with_codec(SnapshotCodecKind::Json).unwrap();
        checkpoint(&json, &graph, None).unwrap();
        let from_json = load::<relate_executor::Graph>(&json).unwrap();

        #[cfg(parquet_codec)]
        let from_parquet = {
            use crate::codec::parquet::{load_nodes, load_rels, Origin};
            let bytes = crate::codec::parquet::nodes_parquet_ids(&graph, 1, &[1, 2]).unwrap();
            let rel_bytes = crate::codec::parquet::rels_parquet_ids(&graph, 1, &[1]).unwrap();
            let loaded = Graph::default();
            load_nodes(&loaded, bytes, Origin::Part(0..i64::MAX)).unwrap();
            load_rels(&loaded, rel_bytes, Origin::Part(0..i64::MAX)).unwrap();
            loaded.set_commit_ts(1);
            loaded
        };

        assert_eq!(signature(&from_json), signature(&graph));
        #[cfg(parquet_codec)]
        assert_eq!(signature(&from_parquet), signature(&graph));
    }

    #[test]
    fn staged_flushes_at_row_and_byte_bounds_and_resets_counter() {
        use std::cell::RefCell;

        let batches = RefCell::new(Vec::new());
        let mut rows_only = super::Staged::new_rows_only(|slice: &[usize]| {
            batches.borrow_mut().push(slice.len());
            Ok(())
        });
        for i in 0..(super::INSTALL_SLICE_ROWS + 3) {
            rows_only.push_row(i).unwrap();
        }
        rows_only.flush().unwrap();
        assert_eq!(*batches.borrow(), vec![super::INSTALL_SLICE_ROWS, 3]);

        #[cfg(parquet_codec)]
        {
            let byte_batches = RefCell::new(Vec::new());
            let mut by_bytes = super::Staged::new(100, |slice: &[usize]| {
                byte_batches.borrow_mut().push(slice.len());
                Ok(())
            });
            by_bytes.push(1, 60).unwrap();
            assert!(byte_batches.borrow().is_empty());
            by_bytes.push(2, 40).unwrap();
            assert_eq!(*byte_batches.borrow(), vec![2]);
            by_bytes.push(3, 50).unwrap();
            assert_eq!(*byte_batches.borrow(), vec![2]);
            by_bytes.flush().unwrap();
            assert_eq!(*byte_batches.borrow(), vec![2, 1]);
        }
    }
}
