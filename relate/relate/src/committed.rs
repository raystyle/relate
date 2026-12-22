//! The committed schema's open-tail application (ADR-0649): what a
//! file-based store's format defines as engine-read, user-owned,
//! version-controlled schema — extracted and validated by the
//! codec's load, carried by [`CommittedSchema`] — becomes the
//! store's runtime state here, never inside the load. Two reasons
//! the tail is the only right place:
//!
//! - The schema text mirror's open-time verification (ADR-0481 §4)
//!   compares the **checkpointed** state; a committed change applied
//!   inside the load would read as drift and refuse the first open
//!   after any file edit — the exact pull-then-open flow the file
//!   exists for. The tail runs after the verification.
//! - The application is the replay path's own machinery: the catalog
//!   facts go in as the redo ops DDL commits record
//!   (`CreateIndex` + `CatalogIndexDetail`, `SetCurrentGraphType`),
//!   through `Graph::apply_redo` — every invariant the redo
//!   applier enforces (group validation, the theater's derived
//!   constraints, the postings floor) holds for a committed schema
//!   exactly as it holds for a WAL-replayed one. No bespoke
//!   mutation seam exists or is needed.
//!
//! The application splits in two halves, because the fresh open and
//! the follow reload need different orderings around the graph swap:
//! [`apply_facts`] runs the redo group against a graph (pure — no
//! `Shared` state), and the store-level ontology state installs with
//! the swap from [`installed_document`], beside the committed-source
//! flag [`crate::ontology::set_committed_source`]. ADR-0719's re-cut is decided once, before either half, by
//! [`resolve`]: the mapping facts always apply, the document only while
//! `ontology` or `ontology-tools` is enabled for the open (`None` when neither
//! is on). A fresh open runs facts on the
//! store's own graph, then installs the state; a follow reload runs
//! facts on the **replacement** graph *before* the swap, so a
//! failing application refuses the reload with the old graph still
//! serving — never a half-applied state.

use relate_executor::Graph;

use crate::{Error, Result};

/// A store's committed schema with ADR-0719's re-cut of ADR-0649
/// decision 5 already decided: the mapping facts — how the vault
/// loads — unconditionally, the document only when the open's resolved
/// preview set enables `ontology` or `ontology-tools` (`None` when neither is
/// on). Built by [`resolve`], the one place
/// the split is decided; the WAL segment magic, the open tail and the
/// follow reload all read the decided value.
pub(crate) struct ResolvedCommitted {
    pub(crate) graph_type: relate_engine_api::graph_type::GraphTypeSpec,
    pub(crate) indexes: Vec<relate_storage::CommittedIndex>,
    /// The document state this open installs — `None` while neither the
    /// `ontology` nor the `ontology-tools` feature is on, whatever the file
    /// holds.
    pub(crate) document: Option<String>,
}

/// Decide ADR-0719's split over the open's resolved preview set (the
/// open's union, or the follow reload's carried one).
pub(crate) fn resolve(
    committed: relate_storage::CommittedSchema,
    preview: relate_core::PreviewFeatures,
) -> ResolvedCommitted {
    let relate_storage::CommittedSchema {
        document,
        graph_type,
        indexes,
    } = committed;
    let load_document = preview.loads_ontology_document();
    ResolvedCommitted {
        graph_type,
        indexes,
        document: load_document.then_some(document),
    }
}

impl ResolvedCommitted {
    /// The graph-facts half against `graph` — [`apply_facts`] over this
    /// schema's own graph type and indexes.
    pub(crate) fn apply_facts(&self, graph: &Graph) -> Result<()> {
        apply_facts(graph, &self.graph_type, &self.indexes)
    }
}

/// The document state a load installs (ADR-0719's re-cut): with a
/// committed schema the file is the document's one source, so the
/// decided document — never a copy an earlier opted-in open checkpointed
/// into the store — is that state; without one, the loaded document is.
/// The open and the follow reload both install it through the paired
/// slot + segment-magic installer, so the two halves never disagree.
pub(crate) fn installed_document(
    committed: Option<&ResolvedCommitted>,
    loaded: Option<String>,
) -> Option<String> {
    match committed {
        Some(committed) => committed.document.clone(),
        None => loaded,
    }
}

/// The store-schema install both loads run against a freshly loaded
/// graph — the open's tail and the follow reload's replacement graph —
/// in the one order: the committed schema's facts (ADR-0649), then a
/// folder store's implicit key constraints (ADR-0406 §2, ADR-0877), then
/// the folder load check over the keys the load returned (ADR-0837), so a
/// file value the graph type refuses fails the load naming its codec key.
///
/// Idempotent by construction: every load re-applies the file's facts,
/// which override same-named catalog state the way any later commit
/// would, so a machine whose sidecar predates a file edit converges
/// without a checkpoint and a converged machine is a no-op. Pure over
/// `graph` and `store`: no `Shared` slot is touched, so the follow reload
/// can run it against the replacement graph before the swap. The document
/// half is not installed here — [`installed_document`] decides it, and
/// the committed-source flag ([`crate::ontology::set_committed_source`])
/// follows the caller's install.
pub(crate) fn apply_store_schema(
    graph: &Graph,
    store: &relate_storage::StoreTarget,
    committed: Option<&ResolvedCommitted>,
    folder_keys: Option<&relate_storage::FolderKeys>,
) -> Result<()> {
    if let Some(committed) = committed {
        committed.apply_facts(graph)?;
    }
    apply_implicit_keys(graph, store)?;
    crate::check_loaded_folder(folder_keys, graph)
}

/// The graph-facts half: the redo group a DDL commit would record —
/// each index's row then its typed detail (the order the DDL path
/// pushes), then the current graph type, whose derived constraints
/// the redo applier re-derives with it. Pure over the graph: no
/// `Shared` slot is touched, so the follow reload can run it against
/// the replacement graph before the swap.
pub(crate) fn apply_facts(
    graph: &Graph,
    graph_type: &relate_engine_api::graph_type::GraphTypeSpec,
    indexes: &[relate_storage::CommittedIndex],
) -> Result<()> {
    // The catalog redo group is the DDL home's own construction
    // (ADR-0649 §6): the op order, the detail shape, the option
    // resolution and the held-row retirement (the committed file is
    // the source and wins, decision 2 — a file edit that retargets or
    // renames an index overrides the machine's stale row the way any
    // later commit would, instead of failing the open on the catalog's
    // duplicate rules) live with `CREATE INDEX` in relate-executor,
    // under one compiler link. This tail keeps only the application.
    let held = graph.named_indexes();
    let facts: Vec<relate_executor::CommittedIndexFact<'_>> = indexes
        .iter()
        .map(|index| relate_executor::CommittedIndexFact {
            name: &index.name,
            detail: &index.detail,
            options: &index.options,
        })
        .collect();
    let ops = relate_executor::committed_catalog_ops(&held, &facts, graph_type)?;
    // Applied through the redo path's own preflight contract: the
    // group's timestamp advances past the loaded state (the applier's
    // ordering invariant), and nothing is appended to the WAL — the
    // advance is in-memory state, recorded durably only by the next
    // publishing checkpoint, whose dirty tracking the applier already
    // marked. A clean session's no-op exit writes nothing (ADR-0646),
    // so an unchanged sidecar simply re-applies at the same +1 on the
    // next open: the advance does not accumulate without a checkpoint.
    // The overflow is the typed error the commit pipeline gives the
    // same counter (never a panic over a corrupt sidecar's u64::MAX).
    apply_open_tail_ops(graph, ops)
}

/// Install the implicit key constraints of a folder store (ADR-0406 §2,
/// ADR-0877) against `graph`: one uniqueness constraint per label its
/// codec's recorded state names a key for (the markdown codec's learned
/// keys), so the write-time check (ADR-0765) refuses a duplicate key
/// before it commits. Applied like the committed schema — through the
/// redo path at the open tail, nothing appended to the WAL — and
/// idempotent: a label the catalog already constrains on its key adds
/// nothing. A store of any other codec, and a folder store with no
/// sidecar yet, install nothing.
pub(crate) fn apply_implicit_keys(
    graph: &Graph,
    store: &relate_storage::StoreTarget,
) -> Result<()> {
    let keys = relate_storage::recorded_implicit_keys(store)?;
    let ops = relate_executor::implicit_key_constraint_ops(
        &graph.named_constraints(),
        &graph.named_indexes(),
        &keys,
    )?;
    apply_open_tail_ops(graph, ops)
}

/// The open tail's one redo application: the group's timestamp advances
/// past the loaded state (the applier's ordering invariant) and nothing
/// is appended to the WAL — the advance is in-memory state, recorded by
/// the next publishing checkpoint. An empty group is skipped — no advance,
/// no dirty mark — so an open with nothing to apply is untouched. The
/// overflow is the typed error the commit pipeline gives the same counter.
fn apply_open_tail_ops(graph: &Graph, ops: Vec<relate_executor::RedoOp>) -> Result<()> {
    if ops.is_empty() {
        return Ok(());
    }
    let ts = graph
        .commit_ts()
        .checked_add(1)
        .ok_or_else(|| Error::storage("commit timestamp overflow"))?;
    graph.apply_redo(ops, ts)
}
