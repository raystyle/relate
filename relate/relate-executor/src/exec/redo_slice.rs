//! The redo slice one write boundary classifies (ADR-0172 §1): the ops
//! since the last validation, classified once per boundary and read by
//! both boundary validators — the constraint validation's own reading
//! (ADR-0172) and the range-index key-size limit's (ADR-0764). The
//! struct lives here, between its two consumers, so the shared
//! classification is neither consumer's private state.

use std::collections::{BTreeSet, HashSet};

use relate_core::{NodeId, RelId};

use crate::redo::RedoOp;

/// The redo ops one write boundary re-checks, classified (ADR-0172 §1).
/// The touched-entity sets and the constraint-specific facts are
/// `pub(super)`: the two boundary validators read them through this one
/// spelling, each its own reading of the shared classification.
#[derive(Default)]
pub(super) struct ValidationSlice {
    /// Number of ops in the slice; zero means nothing to validate.
    pub(super) ops: usize,
    pub(super) nodes: BTreeSet<NodeId>,
    /// Nodes created or whose labels changed: every constraint of their
    /// label re-checks them. A node touched only by property edits is not
    /// here — see [`Self::node_needs_constraint_check`].
    structural: Vec<NodeId>,
    /// The property edits (`SET`/`REMOVE`) of the slice's nodes, ascending
    /// by node id once classified: which keys each node's edits touched.
    /// `structural` and `prop_edits` are sorted by [`Self::classify`] —
    /// [`Self::node_needs_constraint_check`] binary-searches both — and are
    /// plain vectors, not a per-node map, because every created node of a
    /// bulk write passes through them.
    prop_edits: Vec<(NodeId, String)>,
    pub(super) rels: BTreeSet<RelId>,
    /// Nodes that lost a label: the start/end of relationships whose
    /// endpoint-label constraint they may now break.
    pub(super) label_loss: BTreeSet<NodeId>,
    /// Constraints created (or given an enforced label) in the slice.
    pub(super) recheck: HashSet<String>,
    /// A `SetCurrentGraphType` re-derived every enforced label.
    pub(super) recheck_enforced_label_kinds: bool,
}

impl ValidationSlice {
    pub(super) fn classify(ops: &[RedoOp]) -> Self {
        let mut slice = Self {
            ops: ops.len(),
            ..Self::default()
        };
        for op in ops {
            match op {
                RedoOp::CreateNode { id, .. } | RedoOp::AddLabels { id, .. } => {
                    slice.nodes.insert(*id);
                    slice.structural.push(*id);
                }
                RedoOp::SetNodeProp { id, key, .. } | RedoOp::RemoveNodeProp { id, key } => {
                    slice.nodes.insert(*id);
                    slice.prop_edits.push((*id, key.clone()));
                }
                RedoOp::RemoveLabels { id, .. } => {
                    slice.nodes.insert(*id);
                    slice.structural.push(*id);
                    slice.label_loss.insert(*id);
                }
                RedoOp::CreateRel { id, .. }
                | RedoOp::SetRelProp { id, .. }
                | RedoOp::RemoveRelProp { id, .. } => {
                    slice.rels.insert(*id);
                }
                RedoOp::CreateConstraint { name, .. } => {
                    slice.recheck.insert(name.clone());
                }
                RedoOp::CatalogDerivedConstraint { constraint } => {
                    slice.recheck.insert(constraint.name.clone());
                }
                RedoOp::SetCurrentGraphType { .. } => slice.recheck_enforced_label_kinds = true,
                // A deletion can never introduce a violation; the other
                // catalog ops and pull identities touch no entity.
                RedoOp::DeleteNode { .. }
                | RedoOp::DeleteRel { .. }
                | RedoOp::CreateIndex { .. }
                | RedoOp::DropIndex { .. }
                | RedoOp::DropConstraint { .. }
                | RedoOp::CatalogIndexDetail { .. }
                | RedoOp::PutDatabase { .. }
                | RedoOp::DropDatabase { .. }
                | RedoOp::PutGraphType { .. }
                | RedoOp::PullIdentityPut { .. }
                | RedoOp::OntologySet { .. }
                | RedoOp::OntologyDrop { .. } => {}
            }
        }
        slice.structural.sort_unstable();
        slice.prop_edits.sort_unstable();
        slice
    }

    /// Whether a node constraint over `properties` re-checks `id`: a node
    /// created or relabelled in the slice always is; a node touched only by
    /// property edits is only when an edited key is one of the constraint's
    /// properties — every node-constraint kind reads the node's labels and
    /// its own constrained properties, so an edit to any other key cannot
    /// change its verdict.
    pub(super) fn node_needs_constraint_check(&self, id: NodeId, properties: &[String]) -> bool {
        if self.structural.binary_search(&id).is_ok() {
            return true;
        }
        let first = self.prop_edits.partition_point(|(node, _)| *node < id);
        self.prop_edits[first..]
            .iter()
            .take_while(|(node, _)| *node == id)
            .any(|(_, key)| properties.contains(key))
    }

    /// Whether any entity the slice touched stays for a validator to
    /// read — the entity-emptiness fact the two boundary validators ask
    /// beside the fields it derives from.
    pub(super) fn touches_entities(&self) -> bool {
        !(self.nodes.is_empty() && self.rels.is_empty())
    }
}
