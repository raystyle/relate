//! The streaming `graph.json` read (ADR-0050's format, ADR-0555's bounded
//! batches, ADR-0664's open peak): the snapshot's node and relationship
//! arrays install as they parse, staged through the shared
//! [`Staged`](crate::codec::model::Staged) policy in the same bounded
//! slices every codec's install tail uses, so a JSON open holds the
//! file's text, one staged slice per kind, and nothing else — never the
//! parsed [`GraphData`](super::GraphData) with both row vectors, and
//! never the decoded rows over again. A full-snapshot open of a large
//! store costs transient memory proportional to one slice, not to the
//! store.
//!
//! The one whole-store allocation that remains is the file's text, and
//! each staged slice charges its inline row bytes to the open's transient
//! tracker ([`record_transient_lease`](relate_core::record_transient_lease),
//! the same charge the rebuild's row buffers take), so
//! `Database::open_peak_transient_bytes` reports both.
//!
//! Field order is free: the bulk installers validate ids and build
//! adjacency at the restore phase's close, so relationship rows may
//! install before the node rows they reference, and the meta fields may
//! trail the arrays they summarize. One fact must be known *before* the
//! first row decodes — the value encoding — so the load preflights it
//! (with the ontology-presence flag resolve needs) in a no-allocation
//! skip scan, the [`Preflight`] probe the caller runs; it is the only
//! second pass over the text.
//!
//! A row decode or install refusal is carried out of the deserializer
//! through a shared failure stash, unwinding the parse as a serde error
//! and surfacing as [`StreamError::Engine`] — see
//! [`stream_into_graph`]'s comment for why the refusal rides a stash and
//! not the visitor's value.

use std::fmt;

use relate_core::{record_transient_lease, Error, Node, Relationship, Result};
use relate_engine_api::{CheckpointTheater, SnapshotGraph};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;

use super::catalog::{CatalogWire, JsonConstraint, JsonIndex};
use crate::codec::model::{seal_loaded, NodeRow, RelRow, SealTail, Staged};

/// The embedded checkpoint stamp carried by `graph.json`, published atomically
/// with the graph body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PublishedStamp {
    pub(crate) checkpoint_lsn: u64,
    pub(crate) commit_ts: u64,
}

/// The preflight probe: the facts the streaming pass must know before its
/// first row decodes — the value encoding the rows decode with and
/// whether the store carries an inline ontology (ADR-0120 §6), the
/// encoding-resolve flag — read by a no-allocation skip scan. Every other
/// field, both row arrays included, is skipped by
/// [`IgnoredAny`]/`#[serde(default)]`; `ontology` is presence-only —
/// `Option<IgnoredAny>` is `Some` exactly when the key appears, and the
/// document itself is read by the streaming pass.
#[derive(Deserialize)]
pub(super) struct Preflight {
    #[serde(default, deserialize_with = "deserialize_strict_u64")]
    pub(super) value_encoding: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_strict_u64")]
    pub(super) checkpoint_lsn: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_strict_u64")]
    pub(super) commit_ts: Option<u64>,
    #[serde(default)]
    ontology: Option<IgnoredAny>,
}

/// The strict u64 deserializer, the vocabulary's and no derive's: a
/// present value is the integer it is, never `null`-to-`None` — an
/// explicit null is damaged schema, not an absent field.
fn deserialize_strict_u64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<u64>, D::Error> {
    u64::deserialize(deserializer).map(Some)
}

impl Preflight {
    /// Whether the store carries an inline ontology document — the
    /// encoding-resolve flag, read without holding the document.
    pub(super) fn has_ontology(&self) -> bool {
        self.ontology.is_some()
    }

    /// The embedded snapshot stamp, published atomically with `graph.json`:
    /// both absent signals a legacy store (falling back to `manifest.json`),
    /// mismatched presence refuses as damaged schema, and both present
    /// validates `commit_ts` through the canonical [`envelope_commit_ts`]
    /// policy (refusing `u64::MAX`).
    pub(crate) fn stamp(&self) -> Result<Option<PublishedStamp>> {
        match (self.checkpoint_lsn, self.commit_ts) {
            (None, None) => Ok(None),
            (Some(checkpoint_lsn), Some(commit_ts)) => {
                crate::codec::envelope_commit_ts(commit_ts)?;
                Ok(Some(PublishedStamp {
                    checkpoint_lsn,
                    commit_ts,
                }))
            }
            (Some(_), None) => Err(Error::storage(
                "graph.json carries checkpoint_lsn without commit_ts",
            )),
            (None, Some(_)) => Err(Error::storage(
                "graph.json carries commit_ts without checkpoint_lsn",
            )),
        }
    }
}

/// Why a streaming load refused — the one mapping the caller and the
/// tests read it through ([`StreamError::into_error`]): the grammar error
/// as the parse failure (a legacy store's version named from the marker
/// the preflight decoded), the engine error verbatim (annotated by the
/// resolve marker) — the wraps the pre-streaming `from_str` load
/// produced.
pub(super) enum StreamError {
    /// A JSON grammar error.
    Grammar(serde_json::Error),
    /// A row decode or install refusal.
    Engine(Error),
}

impl StreamError {
    /// The engine error this refusal becomes (ADR-0127 Decisions 4 and 7):
    /// the grammar error under the parse-failure wrap, the engine error
    /// verbatim — both attributed to a legacy store through the one
    /// marker the gate resolved (`annotate_legacy_failure` no-ops on a
    /// current store's marker).
    pub(super) fn into_error(self, marker: crate::version::SnapshotMarker) -> Error {
        match self {
            StreamError::Grammar(e) => {
                crate::version::annotate_legacy_failure(super::parse_failure(e), marker)
            }
            StreamError::Engine(error) => crate::version::annotate_legacy_failure(error, marker),
        }
    }
}

/// What a streaming load hands its caller: the complete seal tail and
/// the inline ontology document.
struct LoadedMeta {
    tail: SealTail,
    ontology: Option<String>,
}

/// Stream `text` into a fresh graph (ADR-0555: rows install in bounded
/// slices, never accumulated). `encoding` is the value encoding the
/// preflight resolved; `envelope_commit_ts` the envelope's commit
/// timestamp. A row decode or install refusal surfaces as
/// [`StreamError::Engine`] verbatim, where the decoded-row tail would
/// have raised it; a JSON grammar error as [`StreamError::Grammar`]. The
/// read-only refusal is the decoded-row load's own refusal, answered
/// after the parse for the same reason: only a complete parse proves the
/// store, and the graph a refused open built is discarded whole.
pub(super) fn stream_into_graph<G: SnapshotGraph>(
    text: &str,
    encoding: u64,
    envelope_commit_ts: Option<u64>,
) -> std::result::Result<(G, Option<String>), StreamError> {
    // The one whole-store transient: the text being parsed. The parse
    // borrows it for its whole run; the slices it stages are charged per
    // install.
    let _text = record_transient_lease(text.len() as u64);
    let graph = G::default();
    // A row decode or install refusal is carried out of the deserializer
    // through this stash, unwinding the parse as a serde error and
    // surfacing here as the engine error it is — the mechanism serde's
    // own error path provides. Carrying it in the visitor's value
    // instead (an early `Ok(Err(..))` return) does not work: the
    // visitor returns with the object half-consumed, serde_json's
    // end-of-map validation then rejects the *next* key's comma as a
    // spurious trailing comma, and the grammar error swallows the
    // refusal.
    let mut failure: Option<Error> = None;
    let mut de = serde_json::Deserializer::from_str(text);
    let seed = LoadSeed {
        graph: &graph,
        encoding,
        envelope_commit_ts,
        failure: &mut failure,
    };
    let meta = seed
        .deserialize(&mut de)
        .map_err(|grammar| match failure.take() {
            Some(engine) => StreamError::Engine(engine),
            None => StreamError::Grammar(grammar),
        })?;
    de.end().map_err(StreamError::Grammar)?;
    let LoadedMeta { tail, ontology } = meta;
    seal_loaded(&graph, tail).map_err(StreamError::Engine)?;
    Ok((graph, ontology))
}

/// The wire's field vocabulary, declared once: the key enum the visitor
/// dispatches on and the field list `deserialize_struct` carries come
/// from the same rows, so a field cannot exist on one side and not the
/// other. The write side is pinned to this list by
/// `the_read_vocabulary_is_the_write_vocabulary` in the roundtrip tests:
/// a field `GraphData` gains without a matching row here fails that test,
/// not a silent skip on the read side.
macro_rules! wire_fields {
    ($($variant:ident = $name:literal;)*) => {
        /// The map key, with serde's field-identifier semantics: unknown
        /// keys skip exactly the way the derived `GraphData` skipped
        /// them.
        #[derive(Deserialize)]
        #[serde(field_identifier)]
        enum Field {
            $(
                #[serde(rename = $name)]
                $variant,
            )*
            #[serde(other)]
            Other,
        }

        /// The field list `deserialize_struct` carries, in the writer's
        /// declaration order.
        pub(super) const FIELDS: &[&str] = &[$($name,)*];
    };
}

wire_fields! {
    ValueEncoding = "value_encoding";
    CheckpointLsn = "checkpoint_lsn";
    CommitTs = "commit_ts";
    Nodes = "nodes";
    Relationships = "relationships";
    Indexes = "indexes";
    Constraints = "constraints";
    Theater = "theater";
    NextNodeId = "next_node_id";
    NextRelId = "next_rel_id";
    GraphType = "graph_type";
    ReadOnly = "read_only";
    Ontology = "ontology";
}

/// The top-level seed — the `GraphData` visitor itself: it walks the
/// object's keys, streaming the row arrays into the graph and collecting
/// the meta, and closes through [`Meta::finish`]. An engine refusal
/// unwinds through the shared `failure` stash (see
/// [`stream_into_graph`]'s comment for why it is a stash and not the
/// visitor's value).
struct LoadSeed<'a, G: SnapshotGraph> {
    graph: &'a G,
    encoding: u64,
    /// The envelope's commit timestamp, threaded to the tail the visitor
    /// closes with — the one caller fact the parsed text cannot carry.
    envelope_commit_ts: Option<u64>,
    failure: &'a mut Option<Error>,
}

impl<'de, G: SnapshotGraph> DeserializeSeed<'de> for LoadSeed<'_, G> {
    type Value = LoadedMeta;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<Self::Value, D::Error> {
        deserializer.deserialize_struct("GraphData", FIELDS, self)
    }
}

/// The meta under construction. Every field is presence-tracked —
/// `Option` slots, `Option<()>` where the value itself is not kept — so
/// one guard (the `seen!` macro in the visitor) and one missing-field
/// check ([`Meta::finish`]) cover the whole vocabulary with the derived
/// `GraphData`'s own serde spellings, and the `Option<Option<…>>` fields
/// keep an explicit null distinct from an omitted key for that check.
/// The `nodes` and `relationships` slots are required exactly as the
/// derived reader required the arrays: a `graph.json` without them
/// refuses.
#[derive(Default)]
struct Meta {
    nodes: Option<()>,
    relationships: Option<()>,
    next_node_id: Option<i64>,
    next_rel_id: Option<i64>,
    indexes: Option<Vec<JsonIndex>>,
    constraints: Option<Vec<JsonConstraint>>,
    theater: Option<CheckpointTheater>,
    graph_type: Option<Option<String>>,
    ontology: Option<Option<String>>,
    read_only: Option<bool>,
    /// Whether any row decoded — the commit-timestamp floor's input.
    loaded: bool,
}

impl Meta {
    /// Close the map: require the four fields the derived reader required
    /// — both row arrays and both next ids — with its own missing-field
    /// spelling, and assemble the complete tail (the envelope's commit
    /// timestamp arrives from the seed, the one fact the text cannot
    /// carry) and the returned meta.
    fn finish<E: serde::de::Error>(
        self,
        envelope_commit_ts: Option<u64>,
    ) -> std::result::Result<LoadedMeta, E> {
        self.nodes.ok_or_else(|| E::missing_field("nodes"))?;
        self.relationships
            .ok_or_else(|| E::missing_field("relationships"))?;
        Ok(LoadedMeta {
            tail: SealTail {
                next_node_id: self
                    .next_node_id
                    .ok_or_else(|| E::missing_field("next_node_id"))?,
                next_rel_id: self
                    .next_rel_id
                    .ok_or_else(|| E::missing_field("next_rel_id"))?,
                loaded: self.loaded,
                read_only: self.read_only.unwrap_or_default(),
                wire: CatalogWire {
                    indexes: self.indexes.unwrap_or_default(),
                    constraints: self.constraints.unwrap_or_default(),
                    graph_type: self.graph_type.flatten(),
                },
                envelope_commit_ts,
                theater: self.theater,
            },
            ontology: self.ontology.flatten(),
        })
    }
}

impl<'a, 'de, G: SnapshotGraph> Visitor<'de> for LoadSeed<'a, G> {
    type Value = LoadedMeta;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a GraphData snapshot object")
    }

    fn visit_map<A: MapAccess<'de>>(
        mut self,
        mut map: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        /// Refuse a repeated key with serde's own duplicate-field
        /// spelling — the one guard every arm runs, so the field
        /// vocabulary is checked in one place.
        macro_rules! seen {
            ($slot:expr, $name:literal) => {
                if $slot.is_some() {
                    return Err(serde::de::Error::duplicate_field($name));
                }
            };
        }
        let mut meta = Meta::default();
        while let Some(key) = map.next_key::<Field>()? {
            match key {
                // The preflight already resolved the encoding the rows
                // below decode with — one interpretation of the fact, the
                // probe's; the stream skips it here. The derived
                // `GraphData` ignored unknown keys; so does the stream.
                Field::ValueEncoding | Field::CheckpointLsn | Field::CommitTs | Field::Other => {
                    map.next_value::<IgnoredAny>()?;
                }
                Field::Nodes => {
                    seen!(meta.nodes, "nodes");
                    meta.nodes = Some(());
                    meta.loaded |= self.rows::<Node, A>(&mut map)? > 0;
                }
                Field::Relationships => {
                    seen!(meta.relationships, "relationships");
                    meta.relationships = Some(());
                    meta.loaded |= self.rows::<Relationship, A>(&mut map)? > 0;
                }
                Field::Indexes => {
                    seen!(meta.indexes, "indexes");
                    meta.indexes = Some(map.next_value()?);
                }
                Field::Constraints => {
                    seen!(meta.constraints, "constraints");
                    meta.constraints = Some(map.next_value()?);
                }
                Field::Theater => {
                    seen!(meta.theater, "theater");
                    // The derived field's `deserialize_checkpoint_theater`
                    // spelling: a present value is the theater itself
                    // (an explicit null is damaged schema and refuses
                    // there), an omitted key stays absent.
                    meta.theater = Some(map.next_value::<CheckpointTheater>()?);
                }
                Field::NextNodeId => {
                    seen!(meta.next_node_id, "next_node_id");
                    meta.next_node_id = Some(map.next_value()?);
                }
                Field::NextRelId => {
                    seen!(meta.next_rel_id, "next_rel_id");
                    meta.next_rel_id = Some(map.next_value()?);
                }
                Field::GraphType => {
                    seen!(meta.graph_type, "graph_type");
                    meta.graph_type = Some(map.next_value()?);
                }
                Field::ReadOnly => {
                    seen!(meta.read_only, "read_only");
                    meta.read_only = Some(map.next_value()?);
                }
                Field::Ontology => {
                    seen!(meta.ontology, "ontology");
                    meta.ontology = Some(map.next_value()?);
                }
            }
        }
        meta.finish(self.envelope_commit_ts)
    }
}

impl<'a, G: SnapshotGraph> LoadSeed<'a, G> {
    /// Stream one row array of kind `R` out of `map`, reporting how many
    /// rows it decoded — the seed construction both row arms share, so
    /// the array's field is the only thing an arm spells.
    fn rows<'de, R: StagedRow, A: MapAccess<'de>>(
        &mut self,
        map: &mut A,
    ) -> std::result::Result<usize, A::Error> {
        map.next_value_seed(RowsSeed::<G, R> {
            graph: self.graph,
            encoding: self.encoding,
            failure: &mut *self.failure,
            row: std::marker::PhantomData,
        })
    }
}

/// One row kind the streaming load stages: the wire row an array's
/// elements parse into, the decoded row it becomes, and the bulk
/// installer call that lands a slice.
trait StagedRow: Sized {
    /// The wire row ([`NodeRow`] / [`RelRow`], the durable spelling).
    type Wire: for<'de> Deserialize<'de>;
    /// What the array's `expecting` message names the sequence.
    const EXPECTING: &'static str;
    /// Decode one wire row under the resolved value encoding.
    fn decode(wire: Self::Wire, encoding: u64) -> Result<Self>;
    /// Install one staged slice through the graph's bulk installer.
    fn install<G: SnapshotGraph>(graph: &G, slice: &[Self]) -> Result<()>;
}

impl StagedRow for Node {
    type Wire = NodeRow;
    const EXPECTING: &'static str = "a sequence of node rows";

    fn decode(wire: NodeRow, encoding: u64) -> Result<Self> {
        wire.decode(encoding)
    }

    fn install<G: SnapshotGraph>(graph: &G, slice: &[Self]) -> Result<()> {
        graph.load_checkpoint_nodes(slice)
    }
}

impl StagedRow for Relationship {
    type Wire = RelRow;
    const EXPECTING: &'static str = "a sequence of relationship rows";

    fn decode(wire: RelRow, encoding: u64) -> Result<Self> {
        wire.decode(encoding)
    }

    fn install<G: SnapshotGraph>(graph: &G, slice: &[Self]) -> Result<()> {
        graph.load_checkpoint_rels(slice)
    }
}

/// One row array's seed — the visitor itself: it walks its sequence
/// decoding rows into the shared [`Staged`] run (the row ceiling alone,
/// each install charging the slice's inline row bytes to the open's
/// transient tracker), and reports how many rows it decoded — the fact
/// the loaded flag derives from. An engine refusal unwinds through the
/// shared `failure` stash.
struct RowsSeed<'a, G: SnapshotGraph, R: StagedRow> {
    graph: &'a G,
    encoding: u64,
    failure: &'a mut Option<Error>,
    row: std::marker::PhantomData<R>,
}

impl<'de, G: SnapshotGraph, R: StagedRow> DeserializeSeed<'de> for RowsSeed<'_, G, R> {
    type Value = usize;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de, G: SnapshotGraph, R: StagedRow> Visitor<'de> for RowsSeed<'_, G, R> {
    type Value = usize;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(R::EXPECTING)
    }

    fn visit_seq<A: SeqAccess<'de>>(
        self,
        mut seq: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        // The staged slice's inline row bytes, charged while each install
        // reads it — the rebuild's row-buffer charge, per slice.
        let mut staged = Staged::<R, _>::new_rows_only(|rows: &[R]| {
            let _lease = record_transient_lease(std::mem::size_of_val(rows) as u64);
            R::install(self.graph, rows)
        });
        let mut decoded = 0;
        while let Some(wire) = seq.next_element::<R::Wire>()? {
            let row = stash(R::decode(wire, self.encoding), &mut *self.failure)?;
            decoded += 1;
            stash(staged.push_row(row), &mut *self.failure)?;
        }
        stash(staged.flush(), &mut *self.failure)?;
        Ok(decoded)
    }
}

/// Unwind the parse with an engine failure stashed, so
/// [`stream_into_graph`] returns it verbatim (as [`StreamError::Engine`])
/// instead of wrapping it as a grammar error — the one mechanism a
/// visitor has to stop a serde parse with its own error class, spelled
/// once for every fallible step of the walk.
fn stash<T, E: serde::de::Error>(
    result: Result<T>,
    failure: &mut Option<Error>,
) -> std::result::Result<T, E> {
    result.map_err(|error| {
        let _ = failure.get_or_insert(error);
        E::custom("graph.json load failed before the parse ended")
    })
}
