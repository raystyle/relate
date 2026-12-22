//! The per-batch state (ADR-0210): everything a `CALL { … } IN
//! TRANSACTIONS` batch's checkpoint captures and a failed batch's
//! restore puts back.

use std::collections::{HashMap, HashSet};

use relate_core::{Node, NodeId, RelId, Relationship};

use super::distinct_labels;
use super::prop_ix::ScratchPropIndex;
use crate::graph::{EntityId, LabelProbe};

/// The per-batch state (ADR-0210): everything a `CALL { … } IN
/// TRANSACTIONS` batch's checkpoint captures and a failed batch's
/// restore puts back — one struct, embedded in [`WriteScratch`](super::WriteScratch),
/// so a new field joins the rollback vocabulary by construction: the struct
/// literal itself is the complete capture, where flat fields needed the
/// same entry hand-synced across the `Clone`, `checkpoint`, and
/// `restore` lists, and a forgotten entry there was a silent rollback
/// gap the compiler could not see.
#[derive(Clone)]
pub(super) struct PerBatchState {
    pub(super) snapshot_ts: u64,
    pub(super) nodes: HashMap<NodeId, Node>,
    /// Lazy equality index over `nodes`, posted to only by `push_redo`.
    pub(super) prop_ix: ScratchPropIndex<Node>,
    pub(super) rels: HashMap<RelId, Relationship>,
    /// Lazy relationship equality index over `rels`, posted to only by
    /// `push_redo` (ADR-0185).
    pub(super) rel_prop_ix: ScratchPropIndex<Relationship>,
    pub(super) deleted_nodes: HashSet<NodeId>,
    pub(super) deleted_rels: HashSet<RelId>,
    /// Nodes a non-`DETACH` delete removed while they still had
    /// relationships: the `DeleteConnectedNode` check is a commit-time
    /// check (ADR-0760), so a later clause may still delete those
    /// relationships. Checked and cleared at the write boundary.
    pub(super) connected_deletes: HashSet<NodeId>,
    pub(super) created_nodes: HashSet<NodeId>,
    pub(super) created_rels: HashSet<RelId>,
    pub(super) out_adj: HashMap<NodeId, Vec<RelId>>,
    pub(super) in_adj: HashMap<NodeId, Vec<RelId>>,
    /// Per-label probe of what `snapshot_ts` carries, filled lazily by
    /// `+labels`/`-labels` accounting and shared by clones (ADR-0171).
    pub(super) label_probe: LabelProbe,
    /// Net live occupancy vs the snapshot (this statement's creates /
    /// deletes / SET/REMOVE). `live = snapshot + delta`.
    pub(super) live_label_delta: HashMap<String, i32>,
}

impl PerBatchState {
    pub(super) fn new(snapshot_ts: u64) -> Self {
        Self {
            snapshot_ts,
            nodes: HashMap::new(),
            prop_ix: ScratchPropIndex::default(),
            rels: HashMap::new(),
            rel_prop_ix: ScratchPropIndex::default(),
            deleted_nodes: HashSet::new(),
            deleted_rels: HashSet::new(),
            connected_deletes: HashSet::new(),
            created_nodes: HashSet::new(),
            created_rels: HashSet::new(),
            out_adj: HashMap::new(),
            in_adj: HashMap::new(),
            label_probe: LabelProbe::new(snapshot_ts),
            live_label_delta: HashMap::new(),
        }
    }

    /// The batch's created bytes (REL8-2047): the entities, adjacency and
    /// property state the current batch created — the one listing both the
    /// PROFILE scratch peak ([`WriteScratch::scratch_created_bytes`](super::WriteScratch::scratch_created_bytes), redo
    /// excluded there) and the workspace charge
    /// ([`WriteScratch::sync_workspace`](super::WriteScratch::sync_workspace), redo added back there) read, so
    /// the two figures never drift apart. A read under the borrow, never a
    /// mutation.
    pub(super) fn created_bytes(&self) -> u64 {
        crate::workspace::scratch_created_bytes(
            &self.nodes,
            &self.rels,
            &self.created_nodes,
            &self.created_rels,
            &self.out_adj,
            &self.in_adj,
        )
    }

    /// Undo one created node (ADR-0642's per-statement rollback): the inverse
    /// of the batch entries the create path makes, stated on the state that
    /// owns them — so the rollback vocabulary lives once, and a field added
    /// here is a compile error at its inverse rather than a silent gap.
    pub(super) fn uncreate_node(&mut self, id: NodeId) {
        let node = self
            .nodes
            .remove(&id)
            .expect("a batched CREATE's node is live in the batch");
        self.bump_live_labels(node.labels(), -1);
        self.created_nodes.remove(&id);
    }

    /// The relationship half of [`Self::uncreate_node`]. Both endpoints'
    /// adjacency lists are cleared separately, in one bulk pass over the
    /// statement's dropped ids ([`Self::drop_adjacency`]) — not a scan per
    /// id, so a statement that created many relationships on one endpoint
    /// rolls back in O(adjacency) instead of O(creates × list).
    pub(super) fn uncreate_rel(&mut self, id: RelId) {
        self.rels
            .remove(&id)
            .expect("a batched CREATE's relationship is live in the batch");
        self.created_rels.remove(&id);
    }

    /// Take the statement's dropped relationship ids back off both endpoint
    /// adjacency lists — one retain pass per map, the bulk inverse of the
    /// push each create made. Called once per rolled-back statement, before
    /// the per-entity undo.
    pub(super) fn drop_adjacency(&mut self, dropped: &HashSet<RelId>) {
        for adj in [&mut self.out_adj, &mut self.in_adj] {
            adj.retain(|_, list| {
                list.retain(|id| !dropped.contains(id));
                !list.is_empty()
            });
        }
    }

    /// Whether this batch created `entity`.
    pub(super) fn created(&self, entity: EntityId) -> bool {
        match entity {
            EntityId::Node(id) => self.created_nodes.contains(&id),
            EntityId::Rel(id) => self.created_rels.contains(&id),
        }
    }

    /// Net `delta` onto each distinct label's live-carrier count. The one
    /// home of the accounting: every write verb and the rollback consult it.
    pub(super) fn bump_live_labels(&mut self, labels: &[String], delta: i32) {
        for label in distinct_labels(labels) {
            *self.live_label_delta.entry(label.to_string()).or_insert(0) += delta;
        }
    }
}
