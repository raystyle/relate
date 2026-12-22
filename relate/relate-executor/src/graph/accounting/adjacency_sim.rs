//! The admission estimate's chunk-len simulation (ADR-0850): one
//! `SimChunk` per (node, type), the before/after `adjacency_bytes` frame,
//! and the create/refund edits — split out of `accounting/adjacency.rs`,
//! the overlay's one vocabulary.

use std::collections::HashMap;

use relate_core::NodeId;
use relate_names::RelTypeId;

use crate::graph::adjacency::ChunkLens;

/// One simulated chunk: the delta and sealed hop counts split (ADR-0850) —
/// a create's price rides the summed ladder (the estimator's long-standing
/// basis), the reclaim's refund the delta tier alone, which is the tier the
/// apply's floor measures.
#[derive(Clone, Copy)]
pub(super) struct SimChunk {
    type_id: RelTypeId,
    delta: usize,
    sealed: usize,
}

impl SimChunk {
    /// A chunk founded by one delta hop (bump_adj's create arm).
    fn fresh(type_id: RelTypeId) -> Self {
        Self {
            type_id,
            delta: 1,
            sealed: 0,
        }
    }

    /// The reclaim's prune: the delta hop goes, and the chunk with it when
    /// that was its last hop and no sealed stream covers the type (the
    /// apply path's own drop condition). Answers whether the chunk went.
    fn prune_delta_hop(&mut self) -> bool {
        debug_assert!(self.delta >= 1, "the refund runs only on a resident hop");
        if self.delta == 1 && self.sealed == 0 {
            return true;
        }
        self.delta -= 1;
        false
    }
}

/// The store's [`ChunkLens`] as a sim entry — the one conversion, so
/// neither call site re-derives the field order.
impl From<ChunkLens> for SimChunk {
    fn from(lens: ChunkLens) -> Self {
        Self {
            type_id: lens.type_id,
            delta: lens.delta,
            sealed: lens.sealed,
        }
    }
}

/// The one before/after frame of the chunk-len simulation [`bump_adj`]
/// and [`unbump_adj`] share: resolve the node's sim entry, apply `edit`,
/// and answer the `adjacency_bytes` delta the edit moved, priced over the
/// lens the caller's tier charges.
pub(super) fn sim_adj_floor(
    sim: &mut HashMap<NodeId, Vec<SimChunk>>,
    node: NodeId,
    init: impl FnOnce() -> Vec<SimChunk>,
    lens: impl Fn(&SimChunk) -> usize,
    edit: impl FnOnce(&mut Vec<SimChunk>),
) -> i64 {
    let chunks = sim.entry(node).or_insert_with(init);
    let before = crate::adjacency::adjacency_bytes(chunks.iter().map(&lens));
    edit(chunks);
    crate::adjacency::adjacency_bytes(chunks.iter().map(lens)) as i64 - before as i64
}

pub(super) fn bump_adj(
    sim: &mut HashMap<NodeId, Vec<SimChunk>>,
    node: NodeId,
    type_id: RelTypeId,
    init: impl FnOnce() -> Vec<SimChunk>,
) -> i64 {
    sim_adj_floor(
        sim,
        node,
        init,
        |c| c.delta + c.sealed,
        |chunks| {
            if let Some(slot) = chunks.iter_mut().find(|c| c.type_id == type_id) {
                slot.delta += 1;
            } else {
                chunks.push(SimChunk::fresh(type_id));
            }
        },
    )
}

/// The removal mirror of [`bump_adj`] (ADR-0850): the commit-time reclaim
/// prunes the deleted hop; the emptied chunk goes with it (the kept
/// region's fold driver is the region-only visit arm, not the chunk), and
/// the apply path drops it exactly when the delta empties with an empty
/// sealed stream. Priced over the delta lens — the tier the apply's floor
/// measures. Negative — the refund the delete hands back.
pub(super) fn unbump_adj(
    sim: &mut HashMap<NodeId, Vec<SimChunk>>,
    node: NodeId,
    type_id: RelTypeId,
    init: impl FnOnce() -> Vec<SimChunk>,
) -> i64 {
    sim_adj_floor(
        sim,
        node,
        init,
        |c| c.delta,
        |chunks| {
            if let Some(pos) = chunks.iter().position(|c| c.type_id == type_id) {
                if chunks[pos].prune_delta_hop() {
                    chunks.remove(pos);
                }
            }
        },
    )
}
