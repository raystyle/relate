//! The per-attempt write buffer (ADR-0016) and its rollback image: the
//! scratch the [`ExecGraph`](super::ExecGraph) write view overlays on the
//! committed graph, the one funnel every write posts through
//! (`push_redo`), and the `CALL { … } IN TRANSACTIONS` per-batch
//! checkpoint/restore pair.

use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use crate::graph::QueryStats;
use crate::redo::RedoOp;
use relate_core::tokens::WorkspaceCharge;
use relate_core::{Node, NodeId, RelId, Relationship, Result};
use relate_model::wire::Notification;

use super::batch::PerBatchState;
use super::distinct_labels;
use super::redo_log::RedoLog;
use super::unique::{GroupedWrites, UniqueSpecs};

/// The statement-spanning scratch state (ADR-0309 counters, ADR-0402 applied
/// fact, REL8-1188 statement-local created sets, ADR-0765 write-time
/// uniqueness violation): the facts that outlive one `CALL { … } IN
/// TRANSACTIONS` batch (ADR-0210). One struct, and one
/// unit on both edges of a batch's life:
///
/// - **carried** by [`WriteScratch::rebase`] — a batch commit moves it whole
///   to the next batch's scratch, so a new statement-spanning field joins the
///   survivor set by construction, and a rebase cannot carry one field and
///   drop the next;
/// - **captured** by [`WriteScratch::checkpoint`] and put back whole by
///   [`WriteScratch::restore`], so a rolled-back batch's counters and its
///   applied-change count describe only changes that survived.
///
/// The per-batch [`PerBatchState`] is the other half of the rollback image and
/// is never carried; the redo log is the third (its positional cursor).
#[derive(Clone, Default)]
pub(super) struct StatementState {
    /// The ADR-0309 mutation counters accumulated over the statement's
    /// batches; handed out as the statement's `QueryStats`.
    pub(super) stats: QueryStats,
    /// How many changes the current statement has applied (ADR-0402
    /// Decision 2's applied fact): zero at statement entry
    /// ([`WriteScratch::reset_statement`]) and one per change through the
    /// redo funnel, so the statement's own count *is* the fact — no growth
    /// baseline has to be threaded beside it. An ADR-0210 batch drain
    /// (`take_redo`) does not touch it, and it is part of the rollback
    /// image, so a restored batch leaves it exactly as it was at the
    /// capture — a batch that rolled back applied nothing.
    pub(super) applied_ops: u64,
    /// The node ids *this statement* created through the redo funnel: the
    /// statement-local twin of [`PerBatchState::created_nodes`], which
    /// additionally spans the earlier statements of the transaction. Delete
    /// accounting nets a create only against the statement that counted it —
    /// a delete of a node an earlier statement of the transaction created
    /// counts as this statement's delete, never as a negative create
    /// (REL8-1188). The node and rel twins are filled at the one funnel and
    /// cleared at a statement entry and a batch rebase, so each holds exactly
    /// its statement's creates inside the current batch — never more ids than
    /// the workspace-charged batch twin, whose size the charge measures.
    pub(super) created_nodes: HashSet<NodeId>,
    /// The relationship ids *this statement* created: the rel half of
    /// [`Self::created_nodes`]'s rule.
    pub(super) created_rels: HashSet<RelId>,
    /// The first uniqueness constraint a write of this statement violated
    /// when it landed (ADR-0765): raised at the write boundary whatever a
    /// later write did, and part of the rollback image, so a rolled-back
    /// batch or statement takes its violation with it. Held as the typed
    /// error itself (name, label and property keys), built once when the
    /// violation is recorded.
    pub(super) unique_violation: Option<relate_core::Error>,
    /// The entity whose grouped property change is open, if any
    /// ([`ExecGraph::with_grouped_writes`](super::ExecGraph::with_grouped_writes)):
    /// open only for the span of one SET's writes on that entity.
    pub(super) grouped_writes: Option<GroupedWrites>,
    /// Execution-time query notifications emitted by this statement (e.g.
    /// `db.ontology.set` tool lint warnings).
    pub(super) notifications: Vec<Notification>,
}

/// Per-attempt write buffer. The shared `Graph` is not mutated until `apply_redo`.
///
/// `workspace` is not cloned. A clone keeps the created entities and takes
/// its own reservation once, at clone time, so dropping the original
/// releases the original reservation once.
pub struct WriteScratch {
    /// The per-batch state — checkpointed, restored, and rebased as one.
    pub(super) batch: PerBatchState,
    /// The statement-spanning state — checkpointed and restored with the
    /// per-batch state as one rollback image, and the only half a batch rebase
    /// carries forward.
    pub(super) statement: StatementState,
    /// The change log, with its catalog positions and validation cursor.
    pub(super) redo: RedoLog,
    pub(super) node_id_alloc: Arc<AtomicU64>,
    pub(super) rel_id_alloc: Arc<AtomicU64>,
    /// Owned workspace of entities this statement created. Released on drop.
    pub(super) workspace: relate_core::tokens::WorkspaceCharge,
    /// Moves whenever the catalog this scratch's views read may have
    /// changed: a catalog op through the redo funnel, a redo drain, a
    /// batch rebase, a restore or a statement rollback. Never repeats, so
    /// the cached uniqueness constraints keyed on it cannot be served for a
    /// different catalog.
    pub(super) catalog_epoch: u64,
    /// The uniqueness constraints the write-time check reads (ADR-0765),
    /// as read at one catalog epoch.
    pub(super) unique_specs: Option<UniqueSpecs>,
    /// The commit-deferred property-existence checks of an explicit
    /// transaction (ADR-0797). Transaction-spanning, so it lives beside the
    /// log rather than in the per-statement state.
    pub(super) existence_deferral: ExistenceDeferral,
    pub(super) progress: Option<Arc<relate_engine_api::LiveQueryProgress>>,
}

/// Where a scratch stands on commit-deferred property-existence checks
/// (ADR-0797): the one three-state fact, so the impossible
/// pending-without-deferral combination is unrepresentable.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ExistenceDeferral {
    /// Statement-time checks: auto-commit and the pipelined write batch.
    #[default]
    Immediate,
    /// An explicit transaction: the checks wait for the commit, and no
    /// statement boundary has seen a violation yet.
    Armed,
    /// A statement boundary saw a violation it deferred: the commit owes
    /// the re-check.
    Pending,
}

impl ExistenceDeferral {
    pub(super) fn defers(self) -> bool {
        self != Self::Immediate
    }

    pub(super) fn owes_commit_check(self) -> bool {
        self == Self::Pending
    }

    /// Arm a scratch for commit-time checks; a pending one stays pending.
    pub(super) fn arm(self) -> Self {
        match self {
            Self::Immediate => Self::Armed,
            other => other,
        }
    }

    /// Record a deferred violation; a scratch that does not defer stays so.
    pub(super) fn note_pending(self) -> Self {
        if self.defers() {
            Self::Pending
        } else {
            self
        }
    }
}

impl Clone for WriteScratch {
    fn clone(&self) -> Self {
        let mut cloned = Self {
            batch: self.batch.clone(),
            statement: self.statement.clone(),
            redo: self.redo.clone(),
            node_id_alloc: Arc::clone(&self.node_id_alloc),
            rel_id_alloc: Arc::clone(&self.rel_id_alloc),
            workspace: relate_core::tokens::WorkspaceCharge::empty(),
            catalog_epoch: self.catalog_epoch,
            unique_specs: self.unique_specs.clone(),
            existence_deferral: self.existence_deferral,
            progress: self.progress.clone(),
        };
        // One walk, and only while a ledger is installed. Later writes add
        // a delta on top of this total.
        cloned.sync_workspace_best_effort();
        cloned
    }
}

impl WriteScratch {
    pub fn new(
        snapshot_ts: u64,
        node_id_alloc: Arc<AtomicU64>,
        rel_id_alloc: Arc<AtomicU64>,
    ) -> Self {
        Self::with_statement(
            snapshot_ts,
            StatementState::default(),
            ExistenceDeferral::default(),
            node_id_alloc,
            rel_id_alloc,
            0,
            None,
        )
    }

    /// Build a scratch at `snapshot_ts` carrying `statement`,
    /// `existence_deferral` and optional `progress` at `catalog_epoch` — the one constructor
    /// [`Self::new`] and [`Self::rebase`] share, so the rebase survivor set
    /// is exactly the [`StatementState`], the transaction-spanning
    /// existence deferral, the epoch and the progress handle handed over here.
    fn with_statement(
        snapshot_ts: u64,
        statement: StatementState,
        existence_deferral: ExistenceDeferral,
        node_id_alloc: Arc<AtomicU64>,
        rel_id_alloc: Arc<AtomicU64>,
        catalog_epoch: u64,
        progress: Option<Arc<relate_engine_api::LiveQueryProgress>>,
    ) -> Self {
        Self {
            batch: PerBatchState::new(snapshot_ts),
            statement,
            redo: RedoLog::default(),
            node_id_alloc,
            rel_id_alloc,
            workspace: relate_core::tokens::WorkspaceCharge::empty(),
            catalog_epoch,
            unique_specs: None,
            existence_deferral,
            progress,
        }
    }

    /// The batch's created bytes for PROFILE (REL8-2047): the entities,
    /// adjacency and property state the current batch created — the redo
    /// log's bytes excluded, [`Self::redo_reserved_bytes`] reporting them
    /// as the WAL payload, so the two PROFILE peaks stay disjoint. The
    /// one listing is [`PerBatchState::created_bytes`]; a read under the
    /// borrow, never a mutation.
    pub(crate) fn scratch_created_bytes(&self) -> u64 {
        self.batch.created_bytes()
    }

    /// The redo log's reserved bytes — the WAL payload the current
    /// batch's commit writes (REL8-2047's PROFILE peak).
    pub(crate) fn redo_reserved_bytes(&self) -> u64 {
        self.redo.reserved_bytes()
    }

    /// Move the workspace reservation onto the created entities currently
    /// in this scratch. A refusal leaves the previous reservation and sets
    /// the ledger's sticky error.
    fn sync_workspace(&mut self) -> Result<()> {
        // The one canonical listing ([`PerBatchState::created_bytes`]) with
        // the redo log's bytes added back for the charge, read lazily
        // inside the resize: `resize_with`'s own early exit is the
        // admission-off gate, so a run with no ledger installed never pays
        // the created-state walk (the Clone impl's "one walk, and only
        // while a ledger is installed").
        let Self {
            batch,
            redo,
            workspace,
            ..
        } = self;
        workspace.resize_with(|| batch.created_bytes() + redo.reserved_bytes())?;
        relate_core::tokens::peak_hold("create");
        Ok(())
    }

    /// The post-mutation workspace sync, best-effort (ADR-0042's token
    /// ledger): the charge resize for state already installed — a
    /// clone's created set, a restored checkpoint's entity set. A live
    /// ledger's admission refusal is deliberately not propagated: the
    /// state it would charge for is already applied, so failing the call
    /// would strand half-installed state; the refusal instead sets the
    /// ledger's sticky error, and the next `tokens::poll()` (the
    /// engine's per-clause checkpoint) surfaces it as the typed capacity
    /// error. The one named home of that deferral. The pre-insert
    /// reservations (`reserve_new_node` / `reserve_new_rel`) are the
    /// propagating contrast: nothing is applied yet there, so they fail
    /// closed.
    fn sync_workspace_best_effort(&mut self) {
        let _ = self.sync_workspace();
    }

    /// Add `after - before` to the running workspace total. Best-effort,
    /// like every post-mutation charge (see
    /// [`Self::sync_workspace_best_effort`]): the op is already in the
    /// redo log, so a refusal defers to the ledger's sticky error; the
    /// high-water mark records only the accepted resize. The
    /// admission-off gate is the charge API's own
    /// [`resize_with`](relate_core::tokens::WorkspaceCharge::resize_with)
    /// — the one home of that early exit, like every charge here.
    pub(super) fn shift_workspace(&mut self, before: u64, after: u64) {
        if before == after {
            return;
        }
        let base = self.workspace.bytes();
        let next = if after > before {
            base.saturating_add(after - before)
        } else {
            base.saturating_sub(before - after)
        };
        if self.workspace.resize_with(|| next).is_ok() {
            relate_core::tokens::peak_hold("create");
        }
    }

    /// Reserve the workspace `node` will take before it is inserted. The
    /// admission-off gate is the charge API's own `resize_with`, the one
    /// home of that early exit.
    pub(super) fn reserve_new_node(&mut self, node: &Node) -> Result<()> {
        let before = self.workspace.bytes();
        let delta =
            crate::workspace::created_node_insert_delta(self.batch.created_nodes.len(), node);
        self.workspace
            .resize_with(|| before.saturating_add(delta))?;
        relate_core::tokens::peak_hold("create");
        Ok(())
    }

    /// Reserve the workspace `rel` will take, including its adjacency slot,
    /// before it is inserted. The admission-off gate is the charge API's
    /// own `resize_with`, the one home of that early exit.
    pub(super) fn reserve_new_rel(&mut self, rel: &Relationship) -> Result<()> {
        let before = self.workspace.bytes();
        let delta = crate::workspace::created_rel_insert_delta(
            self.batch.created_rels.len(),
            rel,
            self.batch.out_adj.get(&rel.start).map(Vec::len),
            self.batch.in_adj.get(&rel.end).map(Vec::len),
        );
        self.workspace
            .resize_with(|| before.saturating_add(delta))?;
        relate_core::tokens::peak_hold("create");
        Ok(())
    }

    /// True when this overlay created, updated, or deleted a node, so a
    /// committed range-index cardinality no longer describes the view.
    pub(crate) fn changes_node_membership(&self) -> bool {
        !self.batch.nodes.is_empty() || !self.batch.deleted_nodes.is_empty()
    }

    pub(crate) fn changes_rel_membership(&self) -> bool {
        !self.batch.rels.is_empty() || !self.batch.deleted_rels.is_empty()
    }

    pub(crate) fn touches_entities(&self) -> bool {
        self.changes_node_membership() || self.changes_rel_membership()
    }

    pub(super) fn live_label_delta(&self, label: &str) -> i64 {
        i64::from(self.batch.live_label_delta.get(label).copied().unwrap_or(0))
    }

    /// Net one `label_deltas` outcome into the statement's `+labels` /
    /// `-labels` counters (ADR-0171): each possibly-negative delta is added
    /// saturating and the counter clamps at zero, so a statement never
    /// reports a net-negative count for its own changes. The one home of
    /// the signed label-stat netting every write verb shares.
    pub(super) fn net_label_stats(&mut self, labels_added: i64, labels_removed: i64) {
        self.statement.stats.labels_added = self
            .statement
            .stats
            .labels_added
            .saturating_add(labels_added)
            .max(0);
        self.statement.stats.labels_removed = self
            .statement
            .stats
            .labels_removed
            .saturating_add(labels_removed)
            .max(0);
    }

    pub fn snapshot_ts(&self) -> u64 {
        self.batch.snapshot_ts
    }

    /// Whether this scratch has logged no change yet: every mutation
    /// appends its redo op, so an empty log means the view reads exactly
    /// the base's pinned state (the count short-circuit's exactness
    /// predicate, ADR-0689).
    pub(super) fn has_no_changes(&self) -> bool {
        self.redo.len() == 0
    }

    /// Per-batch rebase (ADR-0210): reset the per-batch state (redo log,
    /// entity maps, prop indexes, adjacency, deleted/created sets, label
    /// probe, live-label delta) at the new snapshot timestamp, keeping the
    /// statement-spanning [`StatementState`] — the accumulated `stats` and the
    /// applied-change count — which moves over as one unit. Its created-id
    /// sets are the one exception, cleared here with the batch's own created
    /// sets: an id nets a create only inside the batch that counted it
    /// (REL8-1188), so a carried id would only grow the sets past the bytes
    /// the workspace charge measures. The survivor set is decided here, next
    /// to the fields, not at the `commit_batch` call site.
    pub(crate) fn rebase(&mut self, new_ts: u64) {
        let mut statement = std::mem::take(&mut self.statement);
        statement.created_nodes.clear();
        statement.created_rels.clear();
        let node_id_alloc = Arc::clone(&self.node_id_alloc);
        let rel_id_alloc = Arc::clone(&self.rel_id_alloc);
        let progress = self.progress.clone();
        *self = Self::with_statement(
            new_ts,
            statement,
            self.existence_deferral,
            node_id_alloc,
            rel_id_alloc,
            self.catalog_epoch + 1,
            progress,
        );
    }

    /// Defer this scratch's property-existence constraint checks to the
    /// transaction's commit (ADR-0797). Set once when an explicit
    /// transaction opens; auto-commit statements and the pipelined write
    /// batch never call it.
    pub fn defer_existence_to_commit(&mut self) {
        self.existence_deferral = self.existence_deferral.arm();
    }

    pub fn take_redo(&mut self) -> Vec<RedoOp> {
        self.catalog_epoch += 1;
        self.redo.take()
    }

    /// Drain the redo and hand its live workspace reservation to the caller.
    ///
    /// The scratch's execution allocation is still represented by the redo
    /// vector while WAL commit serializes and applies it. The caller holds
    /// this charge through that boundary, then drops it once the commit has
    /// either been rejected or acknowledged.
    pub fn take_redo_with_workspace(&mut self) -> Result<(Vec<RedoOp>, WorkspaceCharge)> {
        // `RedoLog::take` converts its compact live entries into a larger
        // final `Vec<RedoOp>`. Reserve that vector before allocating it; the
        // compact source buffer remains live during `collect`, so both
        // allocations are covered at the conversion peak.
        let final_redo_bytes = (self.redo.len() as u64).saturating_mul(size_of::<RedoOp>() as u64);
        self.workspace
            .resize(self.workspace.bytes().saturating_add(final_redo_bytes))?;
        let workspace = std::mem::replace(&mut self.workspace, WorkspaceCharge::empty());
        self.catalog_epoch += 1;
        Ok((self.redo.take(), workspace))
    }

    /// Borrow the accumulated redo without draining it (see
    /// [`RedoLog::ops`]); ADR-0210 batch commits hand the sink a clone
    /// and drain only after the commit succeeds.
    pub(crate) fn redo_ops(&self) -> Vec<RedoOp> {
        self.redo.materialize()
    }

    /// The redo ops at or after `from`: what the statements run since that
    /// position appended. `None` when `from` is past the end — the log
    /// shrank under the caller's cursor, which the caller refuses rather
    /// than reading as nothing. Reads without draining, so a caller
    /// bounding the transaction's prospective commit measures the same ops
    /// that commit will.
    pub fn redo_since(&self, from: usize) -> Option<Vec<RedoOp>> {
        self.redo.ops_since(from)
    }

    /// The one funnel every write goes through: post the op to the lazy
    /// equality indexes, account the ADR-0309 update counters, then append
    /// it to the redo log.
    pub fn push_redo(&mut self, op: RedoOp) {
        if op.is_catalog() {
            self.catalog_epoch += 1;
        }
        self.post_to_indexes(&op);
        self.account_update_counters(&op);
        let before = self.redo.reserved_bytes();
        self.redo.push(op);
        let after = self.redo.reserved_bytes();
        self.shift_workspace(before, after);
        // The one funnel every write posts through also counts the applied
        // changes the ADR-0402 effect reads — entity, schema and catalog
        // writes alike, so a catalog-only statement is not "no effect".
        self.statement.applied_ops += 1;
    }

    /// How many changes the current statement has applied (ADR-0402
    /// Decision 2): zero from the statement entry reset and one per change
    /// through the redo funnel, across ADR-0210 batch drains too.
    pub(crate) fn applied_ops(&self) -> u64 {
        self.statement.applied_ops
    }

    pub(crate) fn push_notification(&mut self, notification: Notification) {
        self.statement.notifications.push(notification);
    }

    pub(crate) fn take_notifications(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.statement.notifications)
    }

    pub(crate) fn set_progress(
        &mut self,
        progress: Option<Arc<relate_engine_api::LiveQueryProgress>>,
    ) {
        self.progress = progress;
    }

    /// The statement-entry reset of the statement-spanning state: the
    /// ADR-0309 mutation counters and the ADR-0402 applied-change count
    /// restart together, as one unit, because both describe one statement
    /// and both survive a batch rebase together. A caller reusing a scratch
    /// across statements (an explicit transaction, the executor's own tests)
    /// therefore reads this statement's facts only.
    pub(crate) fn reset_statement(&mut self) {
        self.statement = StatementState::default();
    }

    /// The ADR-0309 update counters, derived from the redo op at the one
    /// funnel every write goes through: `node_labels_added`/
    /// `node_labels_removed` count labels per node and `properties_written`
    /// counts one per property write. Deriving them from the op keeps the
    /// two counter vocabularies in one accounting site, so a write verb
    /// cannot bump one and forget the other. The same match records which
    /// entities were created — the statement-local set ([`StatementState::
    /// created_nodes`] / `created_rels`) and its transaction-spanning batch
    /// twin ([`PerBatchState::created_nodes`] / `created_rels`) in the same
    /// arm, so the two registration sites cannot drift — the fact the delete
    /// verbs' net-or-count decision reads (REL8-1188).
    fn account_update_counters(&mut self, op: &RedoOp) {
        match op {
            RedoOp::CreateNode {
                id,
                labels,
                properties,
                ..
            } => {
                let label_count = distinct_labels(labels).len();
                self.statement.stats.node_labels_added += label_count as i64;
                self.statement.stats.properties_written += properties.len() as i64;
                self.statement.created_nodes.insert(*id);
                self.batch.created_nodes.insert(*id);
                if let Some(p) = &self.progress {
                    p.add_nodes_created(1);
                    p.add_labels_added(label_count as u64);
                    p.add_properties_set(properties.len() as u64);
                }
            }
            RedoOp::CreateRel { id, properties, .. } => {
                self.statement.stats.properties_written += properties.len() as i64;
                self.statement.created_rels.insert(*id);
                self.batch.created_rels.insert(*id);
                if let Some(p) = &self.progress {
                    p.add_relationships_created(1);
                    p.add_properties_set(properties.len() as u64);
                }
            }
            RedoOp::DeleteNode { .. } => {
                if let Some(p) = &self.progress {
                    p.add_nodes_deleted(1);
                }
            }
            RedoOp::DeleteRel { .. } => {
                if let Some(p) = &self.progress {
                    p.add_relationships_deleted(1);
                }
            }
            RedoOp::AddLabels { labels, .. } => {
                let count = distinct_labels(labels).len();
                self.statement.stats.node_labels_added += count as i64;
                if let Some(p) = &self.progress {
                    p.add_labels_added(count as u64);
                }
            }
            RedoOp::RemoveLabels { labels, .. } => {
                let count = distinct_labels(labels).len();
                self.statement.stats.node_labels_removed += count as i64;
                if let Some(p) = &self.progress {
                    p.add_labels_removed(count as u64);
                }
            }
            // One write per pushed property op: `set_prop_core` pushes a
            // Set op for a non-null value and a Remove op for a null over
            // an existing key; either is one property write (ADR-0309).
            RedoOp::SetNodeProp { .. }
            | RedoOp::RemoveNodeProp { .. }
            | RedoOp::SetRelProp { .. }
            | RedoOp::RemoveRelProp { .. } => {
                self.statement.stats.properties_written += 1;
                if let Some(p) = &self.progress {
                    p.add_properties_set(1);
                }
            }
            // Deletions count no property write or label change (ADR-0309);
            // the catalog ops carry their own counters
            // (`overlay/catalog.rs`) and the store-level ops touch no
            // entity.
            RedoOp::CreateIndex { .. }
            | RedoOp::DropIndex { .. }
            | RedoOp::CreateConstraint { .. }
            | RedoOp::DropConstraint { .. }
            | RedoOp::CatalogIndexDetail { .. }
            | RedoOp::CatalogDerivedConstraint { .. }
            | RedoOp::PutDatabase { .. }
            | RedoOp::DropDatabase { .. }
            | RedoOp::PutGraphType { .. }
            | RedoOp::SetCurrentGraphType { .. }
            | RedoOp::PullIdentityPut { .. }
            | RedoOp::OntologySet { .. }
            | RedoOp::OntologyDrop { .. } => {}
        }
    }

    /// The scratch copy of node `id`. Every `push_redo` producer installs
    /// into `nodes` before pushing, so a miss is internal-state corruption.
    fn scratch_node(nodes: &HashMap<NodeId, Node>, id: NodeId) -> &Node {
        nodes
            .get(&id)
            .expect("producer installs into the scratch before push_redo")
    }

    /// The scratch copy of relationship `id`; same invariant as
    /// [`Self::scratch_node`].
    fn scratch_rel(rels: &HashMap<RelId, Relationship>, id: RelId) -> &Relationship {
        rels.get(&id)
            .expect("producer installs into the scratch before push_redo")
    }

    /// Keep `prop_ix` and `rel_prop_ix` current from the redo funnel
    /// (ADR-0173, ADR-0185): post the `(label, value)` and
    /// `(rel type, value)` pairings each op introduces. Every arm sources
    /// from the scratch maps through [`Self::scratch_node`] /
    /// [`Self::scratch_rel`]. Exhaustive, so a new op must decide here.
    /// Removals post nothing: both indexes are additions-only and every
    /// seek re-verifies its ids. A null value posts nothing too — that
    /// policy is the index API's own ([`ScratchPropIndex::post_value`]'s
    /// shared core), not re-spelled per arm here.
    fn post_to_indexes(&mut self, op: &RedoOp) {
        match op {
            RedoOp::CreateNode { id, .. } => {
                let n = Self::scratch_node(&self.batch.nodes, *id);
                for (key, value) in n.properties() {
                    self.batch.prop_ix.post_value(*id, n.labels(), key, value);
                }
            }
            RedoOp::CreateRel { id, .. } => {
                let r = Self::scratch_rel(&self.batch.rels, *id);
                for (key, value) in r.properties() {
                    self.batch
                        .rel_prop_ix
                        .post_value(*id, r.rel_type(), key, value);
                }
            }
            RedoOp::SetNodeProp { id, key, value } => {
                let n = Self::scratch_node(&self.batch.nodes, *id);
                self.batch.prop_ix.post_value(*id, n.labels(), key, value);
            }
            RedoOp::AddLabels { id, labels } => {
                let n = Self::scratch_node(&self.batch.nodes, *id);
                self.batch.prop_ix.post_labels(*id, labels, n.properties());
            }
            RedoOp::SetRelProp { id, key, value } => {
                let r = Self::scratch_rel(&self.batch.rels, *id);
                self.batch
                    .rel_prop_ix
                    .post_value(*id, r.rel_type(), key, value);
            }
            RedoOp::DeleteNode { .. }
            | RedoOp::DeleteRel { .. }
            | RedoOp::RemoveNodeProp { .. }
            | RedoOp::RemoveRelProp { .. }
            | RedoOp::RemoveLabels { .. }
            | RedoOp::CreateIndex { .. }
            | RedoOp::DropIndex { .. }
            | RedoOp::CreateConstraint { .. }
            | RedoOp::DropConstraint { .. }
            | RedoOp::CatalogIndexDetail { .. }
            | RedoOp::CatalogDerivedConstraint { .. }
            | RedoOp::PutDatabase { .. }
            | RedoOp::DropDatabase { .. }
            | RedoOp::PutGraphType { .. }
            | RedoOp::SetCurrentGraphType { .. }
            | RedoOp::PullIdentityPut { .. }
            | RedoOp::OntologySet { .. }
            | RedoOp::OntologyDrop { .. } => {}
        }
    }

    pub(super) fn alloc_node(&self) -> Result<NodeId> {
        crate::graph::alloc_exhaustible_id(self.node_id_alloc.as_ref(), "node")
    }

    pub(super) fn alloc_rel(&self) -> Result<RelId> {
        crate::graph::alloc_exhaustible_id(self.rel_id_alloc.as_ref(), "relationship")
    }
}

mod rollback;

#[cfg(test)]
pub(crate) use rollback::invertible_by_dropping_creates;
pub use rollback::{ScratchCheckpoint, StatementMark};
