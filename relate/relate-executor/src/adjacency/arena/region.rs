//! One node's view into the sealed arena ([`SealedRegion`]) and the held
//! read guard for batched morsel lookups ([`ArenaReadGuard`]) — split out
//! of `arena.rs`; the arena's private state is this child module's to
//! read, one module tree.

use super::*;

/// Held read guard over a [`SealedArena`] for batched per-morsel lookups.
pub(crate) struct ArenaReadGuard<'a>(pub(super) RwLockReadGuard<'a, ArenaStore>);

impl ArenaReadGuard<'_> {
    /// Physical hop count of `node`'s `type_id` sealed chunk — no decode.
    #[inline]
    pub(crate) fn chunk_len(&self, node: NodeId, type_id: RelTypeId) -> usize {
        self.0.chunk_len(node, type_id)
    }

    /// Decoded visible hops of `node`'s `type_id` sealed chunk at `ts`.
    #[inline]
    pub(crate) fn visible_hops(&self, node: NodeId, type_id: RelTypeId, ts: u64) -> Vec<Hop> {
        self.0.visible_hops(node, type_id, ts)
    }
}

/// One node's view into a [`SealedArena`] (ADR-0599). `Copy` — it holds only
/// the arena and the node id, and re-locks on every access, so it is never
/// held across a hop callback.
#[derive(Clone, Copy)]
pub(crate) struct SealedRegion<'a> {
    pub(super) arena: &'a SealedArena,
    pub(super) node: NodeId,
}

impl SealedRegion<'_> {
    /// Physical hop count of `type_id`'s chunk — no decode.
    pub(crate) fn chunk_len(&self, type_id: RelTypeId) -> usize {
        self.arena.read().chunk_len(self.node, type_id)
    }

    /// Whether every hop in `type_id`'s sealed chunk carries an integer `ts`.
    pub(crate) fn chunk_all_ts_present(&self, type_id: RelTypeId) -> bool {
        self.arena.read().chunk_all_ts_present(self.node, type_id)
    }

    /// Whether the node holds a sealed chunk for `type_id`.
    pub(crate) fn has_chunk(&self, type_id: RelTypeId) -> bool {
        self.arena.read().entry_index(self.node, type_id).is_some()
    }

    /// The span's entry type ids — the span length's own vocabulary, one
    /// read under one lock. A type whose delta chunk a fold's
    /// fully-reclaimed arm removed keeps its sealed entry (the tombstones
    /// it still holds), so the delta's chunk list alone undercounts the
    /// span; the admission wall reads this, never the delta alone.
    pub(crate) fn type_ids(&self) -> Vec<RelTypeId> {
        let s = self.arena.read();
        s.entries[s.range_of(self.node)]
            .iter()
            .map(|e| e.type_id)
            .collect()
    }

    /// How many sealed chunks the node holds (one per type).
    #[cfg(any(test, feature = "research", feature = "test-hooks"))]
    pub(crate) fn chunk_count(&self) -> usize {
        self.arena.read().range_of(self.node).len()
    }

    /// Whether a tombstone can be reclaimed at `horizon` (ADR-0551): its
    /// sealed position or its delta hop is at or below it.
    pub(crate) fn reclaimable(&self, type_id: RelTypeId, horizon: u64) -> bool {
        let s = self.arena.read();
        s.entry_index(self.node, type_id)
            .is_some_and(|i| s.tombstones[i].values().any(|t| t.dead_at(horizon)))
    }

    /// The heap the tombstone map gains from the ids it holds no tombstone
    /// for yet — the in-place update arm of the delete path asked of a
    /// whole batch (ADR-0551), one entry lookup and one map probe per id
    /// (ADR-0850), never a scan of the entry's history. `None` when the
    /// type holds no entry: the founding price is the caller's own arm
    /// (the one statement of which price applies).
    pub(crate) fn tombstone_growth_bytes(
        &self,
        type_id: RelTypeId,
        ids: &HashSet<RelId>,
    ) -> Option<u64> {
        let s = self.arena.read();
        s.entry_index(self.node, type_id).map(|i| {
            let fresh = ids
                .iter()
                .filter(|id| !s.tombstones[i].contains_key(*id))
                .count();
            id_map_growth(s.tombstones[i].len(), fresh, tombstone_bucket_stride())
        })
    }

    /// The hop stream `type_id` holds, decoded, tombstones unfiltered.
    pub(crate) fn decoded(&self, type_id: RelTypeId) -> Vec<Hop> {
        let s = self.arena.read();
        match s.entry_index(self.node, type_id) {
            Some(i) => {
                let e = s.entries[i];
                codec::decode_chunk(s.stream_of(i), e.hops as usize)
            }
            None => Vec::new(),
        }
    }

    /// The hop stream `type_id` holds, decoded and with the hops a tombstone
    /// hides at `ts` dropped.
    pub(crate) fn visible_hops(&self, type_id: RelTypeId, ts: u64) -> Vec<Hop> {
        self.arena.read().visible_hops(self.node, type_id, ts)
    }

    /// A copy of `type_id`'s tombstones (tests and the fold's clone). The
    /// map's iteration order is arbitrary; the fold's consumption is
    /// order-independent (ADR-0850).
    pub(crate) fn tombstones(&self, type_id: RelTypeId) -> Vec<Tombstone> {
        let s = self.arena.read();
        s.entry_index(self.node, type_id)
            .map_or_else(Vec::new, |i| {
                s.tombstones[i]
                    .iter()
                    .map(|(&id, t)| Tombstone {
                        id,
                        xmax: t.xmax,
                        deleted: t.deleted,
                    })
                    .collect()
            })
    }

    /// Record a versioned tombstone for a hop the write superseded (ADR-0551).
    pub(crate) fn tombstone_deleted(
        &self,
        type_id: RelTypeId,
        rid: RelId,
        ts: u64,
        supersede: Supersede,
    ) {
        self.arena
            .write()
            .tombstone_deleted(self.node, type_id, rid, ts, supersede);
    }

    /// Reclaim the streamless entries' dead tombstones of a region-only
    /// node (ADR-0850): the commit-time reclaim dropped the delta entry,
    /// so no delta hop survives for a tombstone to hide — an entry whose
    /// tombstones are all dead at `horizon` drops outright, as the fold's
    /// zero-hop reclaim arm does for chunk-driven nodes.
    pub(crate) fn reclaim_streamless(&self, horizon: u64) {
        self.arena.write().reclaim_streamless(self.node, horizon);
    }

    /// Store one type's sealed hop stream and tombstones, or drop the type's
    /// entry when both are empty.
    pub(crate) fn put_chunk(
        &self,
        type_id: RelTypeId,
        hops: &[Hop],
        tombstones: Vec<Tombstone>,
    ) -> bool {
        self.arena
            .write()
            .put_chunk(self.node, type_id, hops, tombstones)
    }
}
