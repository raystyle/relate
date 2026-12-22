//! Bounded-window hop paging for graph adjacency traversals.
//!
//! Provides [`HopBuf`], [`HopWalk`], and [`HOP_BATCH`] so neighbor scans over
//! high-degree nodes retain at most [`HOP_BATCH`] hops in flight, keeping peak
//! workspace independent of node degree.

use relate_core::{NodeId, RelId};
use relate_ir::Direction;

use crate::store::RelTypes;

use super::adjacency::{AdjSide, HopPage};
use super::Graph;

/// Most hops one [`Graph::try_for_each_hop_batch_resolved_at`] call resolves.
pub(crate) const HOP_BATCH: usize = 256;

/// One resolved hop of the batched reader: the relationship and the node it
/// reaches from the node being walked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PeerHop {
    pub(crate) peer: NodeId,
    pub(crate) rid: RelId,
}

/// The reusable buffers of a batched hop read: the node's hop ids copied
/// out of the adjacency guard and the resolved [`PeerHop`] batch. A
/// read keeps them across nodes, so a hop list is never allocated per node;
/// they grow to the largest degree seen. Cloning yields an empty value: a
/// copy of a search must never carry a node's hop list.
#[derive(Default)]
pub(crate) struct HopBuf {
    pub(super) ids: Vec<RelId>,
    pub(super) hops: Vec<PeerHop>,
}

impl HopBuf {
    /// Clear the active window of resolved hops.
    pub(crate) fn clear_window(&mut self) {
        self.hops.clear();
    }

    /// Retain only hops matching the predicate within the active window.
    pub(crate) fn retain_window(&mut self, f: impl FnMut(&PeerHop) -> bool) {
        self.hops.retain(f);
    }

    /// Extend the active window with hops from a slice.
    pub(crate) fn extend_window(&mut self, hops: &[PeerHop]) {
        self.hops.extend_from_slice(hops);
    }

    /// Return the active window from `start`.
    pub(crate) fn window(&self, start: usize) -> &[PeerHop] {
        &self.hops[start..]
    }

    /// Length of the active window of hops.
    pub(crate) fn window_len(&self) -> usize {
        self.hops.len()
    }

    /// The exact heap capacity in bytes retained by the hop and id buffers.
    pub(crate) fn retained_bytes(&self) -> u64 {
        crate::memory::vec_heap_exact(self.ids.capacity(), std::mem::size_of::<RelId>() as u64)
            .saturating_add(crate::memory::vec_heap_exact(
                self.hops.capacity(),
                std::mem::size_of::<PeerHop>() as u64,
            ))
    }
}

impl Clone for HopBuf {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// A resumable walk over a node's visible hops yielding at most [`HOP_BATCH`]
/// neighbors per batch. Reuses internal buffers across refills.
pub(crate) struct HopWalk<'a> {
    node: NodeId,
    dir: Direction,
    ts: u64,
    types: RelTypes,
    sides: [Option<(AdjSide<'a>, Direction)>; 2],
    side_idx: usize,
    page: HopPage,
}

impl<'a> HopWalk<'a> {
    /// Open a new resumable walk over `node`'s visible hops at `ts`.
    pub(crate) fn new(
        graph: &'a Graph,
        node: NodeId,
        dir: Direction,
        ts: u64,
        types: RelTypes,
    ) -> Self {
        let mut sides = [None, None];
        for (i, (side, scan_dir)) in graph.sides(dir).enumerate() {
            sides[i] = Some((side, scan_dir));
        }
        HopWalk {
            node,
            dir,
            ts,
            types,
            sides,
            side_idx: 0,
            page: HopPage::default(),
        }
    }

    /// Pull the next batch of at most [`HOP_BATCH`] resolved visible hops, or `None` if done.
    pub(crate) fn next_batch<'b>(
        &mut self,
        graph: &Graph,
        buf: &'b mut HopBuf,
    ) -> Option<&'b [PeerHop]> {
        buf.hops.clear();
        while buf.hops.len() < HOP_BATCH {
            let Some(Some((side, scan_dir))) = self.sides.get(self.side_idx).copied() else {
                break;
            };
            let needed = HOP_BATCH - buf.hops.len();
            buf.ids.clear();
            side.copy_hop_ids_page(
                &mut self.page,
                self.node,
                self.ts,
                &self.types,
                needed,
                &mut buf.ids,
            );
            if buf.ids.is_empty() {
                self.side_idx += 1;
                self.page.reset();
                continue;
            }
            let skip_self_loops = self.dir == Direction::Both && scan_dir == Direction::Incoming;
            let HopBuf { ids, hops } = buf;
            graph
                .resolve_visible_endpoints(ids, self.ts, |rid, start, end| {
                    if skip_self_loops && start == end {
                        return Ok::<(), std::convert::Infallible>(());
                    }
                    if let Some(peer) = crate::store::hop_other(self.node, start, end, self.dir) {
                        hops.push(PeerHop { peer, rid });
                    }
                    Ok(())
                })
                .expect("endpoint resolution is infallible");
        }
        if buf.hops.is_empty() {
            None
        } else {
            Some(&buf.hops)
        }
    }

    /// Exact heap bytes retained by the walk's internal page cache.
    pub(crate) fn retained_bytes(&self) -> u64 {
        self.page.retained_bytes()
    }
}
