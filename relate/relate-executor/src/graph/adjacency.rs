//! Adjacency access (ADR-0031/ADR-0033 typed chunks): degree, neighbor
//! iteration, and snapshot-visible traversal — split out of `mod.rs`.
//!
//! Not to be confused with [`crate::adjacency`], the store tier these
//! accessors read and write: the typed hop chunks, the sealed stream, and
//! the fold between them.
use relate_names::RelTypeId;

use super::id_vec::IdVec;
use super::rebuild::RelRow;
use super::shard::{self, ShardPartition};
use super::*;
use crate::adjacency::{streams_admit, Hop, SealedRegion, SealedStream};

/// One adjacency chunk's type with its delta and sealed hop counts split —
/// named, because the two integers swap silently as a tuple (ADR-0850: the
/// reclaim refund's simulation prices the delta tier alone).
#[derive(Clone, Copy, Debug)]
pub(super) struct ChunkLens {
    pub(super) type_id: RelTypeId,
    pub(super) delta: usize,
    pub(super) sealed: usize,
}

/// One adjacency chunk's type and delta + sealed hop count — named, because
/// the two integers swap silently as a tuple.
#[derive(Clone, Copy, Debug)]
pub(super) struct ChunkHops {
    pub(super) type_id: RelTypeId,
    pub(super) hops: usize,
}

/// Resume position and sealed-chunk decode cache within a single adjacency side's typed chunks.
#[derive(Clone, Debug, Default)]
pub(crate) struct HopPage {
    type_idx: usize,
    delta_idx: usize,
    sealed_idx: usize,
    sealed: Option<Vec<crate::adjacency::Hop>>,
}

impl HopPage {
    fn restart(&mut self, type_idx: usize) {
        *self = Self {
            type_idx,
            ..Self::default()
        };
    }

    /// Advance to the next type chunk, resetting within-chunk indices and clearing the sealed cache.
    pub(crate) fn advance_chunk(&mut self) {
        self.restart(self.type_idx + 1);
    }

    /// Reset position and cache for the next adjacency side.
    pub(crate) fn reset(&mut self) {
        self.restart(0);
    }

    /// Heap capacity in bytes retained by the decoded sealed chunk cache.
    pub(crate) fn retained_bytes(&self) -> u64 {
        self.sealed.as_ref().map_or(0, |v| {
            crate::memory::vec_heap_exact(
                v.capacity(),
                std::mem::size_of::<crate::adjacency::Hop>() as u64,
            )
        })
    }
}

fn type_id_at(by_type: &TypedAdj, types: &RelTypes, type_idx: usize) -> Option<RelTypeId> {
    match types.ids() {
        None => by_type.chunks.get(type_idx).map(|c| c.type_id),
        Some(mut it) => it.nth(type_idx),
    }
}

/// One direction's adjacency pair: the live delta map and the sealed side
/// table beside it (ADR-0551), borrowed together. The pairing
/// (`out_adj`/`sealed_out`, `in_adj`/`sealed_in`) is stated once, in
/// [`Graph::out_side`] and [`Graph::in_side`]; every reader, writer and
/// estimator takes the side, so an out/in mix-up between the two halves
/// cannot be written.
#[derive(Clone, Copy)]
pub(crate) struct AdjSide<'a> {
    delta: &'a IdVec<TypedAdj>,
    sealed: &'a SealedArena,
}

impl<'a> AdjSide<'a> {
    /// This side's live delta map.
    pub(super) fn delta(&self) -> &'a IdVec<TypedAdj> {
        self.delta
    }

    /// This side's sealed side table.
    pub(super) fn sealed(&self) -> &'a SealedArena {
        self.sealed
    }

    /// `node`'s delta chunks and its sealed region, both read guards taken
    /// delta first (the order every adjacency accessor takes them in).
    /// `None` when the node has no delta entry.
    pub(super) fn with_adj<R>(
        &self,
        node: NodeId,
        f: impl FnOnce(&TypedAdj, Option<SealedRegion<'_>>) -> R,
    ) -> Option<R> {
        let adj = self.delta.get(&node)?;
        let region = self.sealed.region(node);
        Some(f(&adj, region))
    }

    /// Append `node`'s visible hop ids at `ts` to `ids`, in merged order,
    /// and drop the store guard before returning. `IdVec`'s lock is not
    /// re-entrant, so no caller visits hops while holding it.
    fn copy_hop_ids(&self, node: NodeId, ts: u64, types: &RelTypes, ids: &mut Vec<RelId>) {
        self.with_adj(node, |by_type, region| match types.ids() {
            None => by_type.for_each_hop(region, ts, |hop| ids.push(hop.id)),
            Some(type_ids) => {
                for tid in type_ids {
                    by_type.for_each_hop_of(region, tid, ts, |hop| ids.push(hop.id));
                }
            }
        });
    }

    /// Append at most `limit` visible hop ids of `node` at `ts` to `ids` in merged order,
    /// resuming from `page`, caching the decoded sealed chunk in `page.sealed`, and advance `page`.
    pub(crate) fn copy_hop_ids_page(
        &self,
        page: &mut HopPage,
        node: NodeId,
        ts: u64,
        types: &RelTypes,
        limit: usize,
        ids: &mut Vec<RelId>,
    ) {
        if limit == 0 {
            return;
        }
        let target_len = ids.len().saturating_add(limit);
        self.with_adj(node, |by_type, region| {
            loop {
                if ids.len() >= target_len {
                    return;
                }
                let Some(type_id) = type_id_at(by_type, types, page.type_idx) else {
                    return;
                };

                let chunk = by_type.chunks.iter().find(|c| c.type_id == type_id);
                let sealed = page.sealed.get_or_insert_with(|| {
                    region.map_or_else(Vec::new, |r| r.visible_hops(type_id, ts))
                });

                let stopped = crate::adjacency::merge_chunk_from(
                    chunk,
                    sealed,
                    &mut page.delta_idx,
                    &mut page.sealed_idx,
                    |hop| {
                        ids.push(hop.id);
                        if ids.len() >= target_len {
                            std::ops::ControlFlow::Break(())
                        } else {
                            std::ops::ControlFlow::Continue(())
                        }
                    },
                );

                if stopped.is_break() {
                    return;
                }

                // Current type's chunk is exhausted.
                page.advance_chunk();
            }
        });
    }

    /// Whether every hop of `node` on `type_id` across delta and sealed tiers
    /// carries an integer `ts`. A missing delta slot means `node` has zero
    /// edges on this side (every node with sealed edges holds a delta slot),
    /// which vacuously satisfies the invariant.
    fn all_ts_present(&self, node: NodeId, type_id: RelTypeId) -> bool {
        self.with_adj(node, |adj, region| adj.all_ts_present(region, type_id))
            .unwrap_or(true)
    }

    /// Drop both of this side's tables — the wholesale build's replacement
    /// step, so a rebuild clears the pair it installs into in one place.
    fn clear(&self) {
        self.delta.clear();
        self.sealed.clear();
    }

    /// Every physical hop id of `node` in merged order, no visibility filter.
    fn flatten(&self, node: NodeId) -> Vec<RelId> {
        self.with_adj(node, |adj, region| adj.flatten(region))
            .unwrap_or_default()
    }

    /// One node's adjacency floor in this direction: the delta hop bytes.
    /// The sealed tier is a graph-level arena (ADR-0599); the write path
    /// charges its events per region through `Graph::price_sealed_event`,
    /// never a whole-tier walk.
    pub(super) fn floor(&self, node: NodeId) -> u64 {
        self.delta.get(&node).map_or(0, |adj| adj.floor_bytes())
    }

    /// [`Self::remove`] that leaves the sealed region standing when the
    /// chunk empties (ADR-0850): the commit-time reclaim prunes the delta
    /// hop only; the tombstone the delete recorded is the fold's to
    /// resolve.
    pub(super) fn remove_keep_region(&self, node: NodeId, type_id: RelTypeId, id: RelId) {
        if let Some(mut adj) = self.delta.get_mut(&node) {
            adj.remove_keep_region(self.sealed.region(node), type_id, id);
        }
        self.delta.remove_if(&node, TypedAdj::is_empty);
    }

    /// Whether `id`'s hop sits in `node`'s `type_id` delta chunk — the
    /// admission estimate's residence probe for the reclaim refund
    /// (ADR-0850): only a delta-resident hop is pruned at commit.
    pub(super) fn delta_hop_present(&self, node: NodeId, type_id: RelTypeId, id: RelId) -> bool {
        self.delta
            .get(&node)
            .is_some_and(|adj| adj.chunk_contains(type_id, id))
    }

    /// One [`ChunkLens`] per chunk of `node`, in first-seen type order —
    /// the split the reclaim refund's simulation prices (ADR-0850): the
    /// refund moves the delta tier alone.
    pub(super) fn chunk_lens_split(&self, node: NodeId) -> Vec<ChunkLens> {
        self.with_adj(node, |adj, region| {
            adj.chunk_lens(region)
                .map(|(type_id, delta, sealed)| ChunkLens {
                    type_id,
                    delta,
                    sealed,
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// One [`ChunkHops`] per chunk of `node`, in first-seen type order.
    pub(super) fn hop_counts(&self, node: NodeId) -> Vec<ChunkHops> {
        self.with_adj(node, |adj, region| {
            adj.chunk_lens(region)
                .map(|(type_id, delta, sealed)| ChunkHops {
                    type_id,
                    hops: delta + sealed,
                })
                .collect()
        })
        .unwrap_or_default()
    }

    pub(super) fn insert(&self, node: NodeId, type_id: RelTypeId, id: RelId, ts: Option<i64>) {
        self.delta.entry(node).or_default().insert(type_id, id, ts);
    }

    pub(super) fn reposition(
        &self,
        node: NodeId,
        type_id: RelTypeId,
        id: RelId,
        ts: Option<i64>,
        xmax: u64,
    ) {
        let mut adj_entry = self.delta.entry(node);
        // Only a sealed chunk can hold a position to supersede; a delta-only
        // hop is removed outright, so recording its tombstone would leave an
        // empty region — and its slot array — behind for nothing.
        let region = self
            .sealed
            .region(node)
            .filter(|region| region.has_chunk(type_id));
        match region {
            Some(region) => adj_entry
                .or_default()
                .reposition(region, type_id, id, ts, xmax),
            None => {
                let adj = adj_entry.or_default();
                adj.remove(None, type_id, id);
                adj.insert(type_id, id, ts);
            }
        }
    }

    /// Remove one hop from `node`'s `type_id` chunk (LABS-1116: the GC prunes
    /// the hops of chains it removed, so adjacency never references a rel the
    /// version map no longer holds). A node left with no chunks leaves no
    /// adjacency entry behind — `remove_if` re-checks emptiness under the
    /// store's write lock, so a racing insert that recreated a chunk wins and
    /// the entry stays. A sealed region the removal emptied drops its arena
    /// entry too (the fold's `put_chunk` with an empty stream drops it).
    pub(super) fn remove(&self, node: NodeId, type_id: RelTypeId, id: RelId) {
        if let Some(mut adj) = self.delta.get_mut(&node) {
            adj.remove(self.sealed.region(node), type_id, id);
        }
        self.delta.remove_if(&node, TypedAdj::is_empty);
    }

    /// Record the versioned tombstone a delete places on `node`'s hop
    /// (ADR-0551). A hop that only lives in the delta records one too — the
    /// write path never decodes the sealed stream to find out, and the fold
    /// resolves it (a tombstone whose id names no position is dropped; a
    /// deleted delta hop folds in under its delete stamp). The delta entry is
    /// not a precondition: [`Self::remove`] drops it one `IdVec` lock ahead
    /// of the sealed region's, and the tombstone must land in that window
    /// too.
    pub(super) fn tombstone_deleted(&self, node: NodeId, type_id: RelTypeId, id: RelId, xmax: u64) {
        self.sealed.tombstone_deleted(
            node,
            type_id,
            id,
            xmax,
            crate::adjacency::Supersede::Deleted,
        );
    }

    /// One fold pass of this side (ADR-0551 / ADR-0599) — the checkpoint's
    /// watermark gate, which also notes stability baselines. Two phases:
    /// the map's one write guard must not span other nodes' folds. The
    /// collection walk asks each node whether it has work and keeps the
    /// nodes that answer; the write phase hands each of them to the tier,
    /// which selects, folds and notes under that node's guard.
    fn fold(&self, horizon: u64) {
        let mut nodes = Vec::new();
        self.delta.for_each(|node, adj| {
            if adj.has_fold_work(self.sealed.region(node), horizon) {
                nodes.push(node);
            }
        });
        for node in nodes {
            let Some(mut adj) = self.delta.get_mut(&node) else {
                continue;
            };
            adj.fold_at(self.sealed.region_or_default(node), horizon);
        }
        // ADR-0850: the commit-time reclaim drops the delta entry but
        // keeps the region; its tombstones are reclaimed here, where the
        // delta walk can no longer drive it. The delta-membership filter
        // is stated here, and reclaimability is stamp-based
        // (`TombstoneStamps::dead_at`), not residence-based: the sweep
        // visits only entries holding a tombstone dead at the horizon,
        // and `reclaim_streamless`'s retain keeps any above it.
        for node in self.sealed.streamless_reclaimable_nodes(horizon) {
            if self.delta.contains_key(&node) {
                continue;
            }
            self.sealed
                .region_or_default(node)
                .reclaim_streamless(horizon);
        }
    }

    /// Adjacency length without allocation or type/overlay filtering.
    fn len(&self, node: NodeId) -> usize {
        self.with_adj(node, |adj, region| {
            adj.chunk_lens(region)
                .map(|(_, delta, sealed)| delta + sealed)
                .sum()
        })
        .unwrap_or(0)
    }

    /// Length over the resolved `type_ids`.
    fn typed_len(&self, node: NodeId, type_ids: impl Iterator<Item = RelTypeId>) -> usize {
        self.with_adj(node, |adj, region| {
            type_ids.map(|type_id| adj.total_len(region, type_id)).sum()
        })
        .unwrap_or(0)
    }
}

impl Graph {
    /// The outgoing adjacency pair — the one place `out_adj` meets
    /// `sealed_out`.
    pub(super) fn out_side(&self) -> AdjSide<'_> {
        AdjSide {
            delta: &self.out_adj,
            sealed: &self.sealed_out,
        }
    }

    /// The sides a walk in `dir` reads, each with the scan direction it
    /// answers to: the one expansion of a (possibly `Both`) direction into
    /// adjacency pairs, outgoing side first.
    pub(super) fn sides(
        &self,
        dir: relate_ir::Direction,
    ) -> impl Iterator<Item = (AdjSide<'_>, relate_ir::Direction)> {
        use relate_ir::Direction;
        [
            (self.out_side(), Direction::Outgoing),
            (self.in_side(), Direction::Incoming),
        ]
        .into_iter()
        .filter(move |&(_, scan_dir)| dir == Direction::Both || dir == scan_dir)
    }

    /// The incoming adjacency pair — the one place `in_adj` meets
    /// `sealed_in`.
    pub(super) fn in_side(&self) -> AdjSide<'_> {
        AdjSide {
            delta: &self.in_adj,
            sealed: &self.sealed_in,
        }
    }
}

/// Which endpoint of a [`RelRow`] one direction's grouping pass keys on —
/// the start side (the out adjacency) or the end side (the in adjacency).
#[derive(Clone, Copy)]
pub enum Side {
    Start,
    End,
}

impl Side {
    fn endpoint(&self, row: &RelRow) -> NodeId {
        match self {
            Side::Start => row.start,
            Side::End => row.end,
        }
    }

    /// This direction's adjacency pair — the one place the endpoint a
    /// direction partitions rows by meets the tables it installs into, so
    /// the two cannot be paired the wrong way round.
    fn adj(self, graph: &Graph) -> AdjSide<'_> {
        match self {
            Side::Start => graph.out_side(),
            Side::End => graph.in_side(),
        }
    }
}

/// One direction's wholesale build: the direction's delta keyed by its
/// [`Side`] endpoint, each (node, type) run handed to [`TypedAdj::from_runs`]
/// — no per-hop binary search or memmove, and the chunk order and hop order
/// are the store tier's, the order an id-ordered load's incremental
/// [`AdjSide::insert`]s leave (the wholesale build's pinned contract).
///
/// Sharded on that same endpoint (the partition its caller hands it), so
/// a shard owns every row of every node it carries and builds those
/// nodes whole. The per-node delta follows `from_runs`'s order (each run's
/// first rel id, hops `cmp_ts_desc`, both total orders over a node's own
/// hops), and the sealed chunks are encoded by the shards straight from
/// their sorted runs into streams of their own — the build pass's own
/// emission (ADR-0608), not a second walk, and no shard touches the
/// arena's lock. The streams are laid into the arena once, in shard order,
/// into buffers reserved at their final size, so the closing fit copies
/// nothing and no dead ranges are left to compact.
fn build_side(graph: &Graph, rows: &[RelRow], side: Side, shards: &mut ShardPartition) {
    // The replace-wholesale step belongs to the build that replaces: this
    // side's pair is emptied here, so a rebuild cannot leave a direction's
    // stale chunks behind.
    let adjacency = side.adj(graph);
    adjacency.clear();
    let parts = shard::run_shards(shards, |shard| build_shard(rows, shard, side, true));
    // Each shard's stream passed the arena wall on its own bytes; the sum is
    // what the install lays. Over the wall, no shard sees it, so the side is
    // built again with every run in the delta tier (ADR-0599) — the open
    // returns the same graph, only unsealed.
    let parts = if streams_admit(parts.iter().map(|(_, stream)| stream)) {
        parts
    } else {
        drop(parts);
        shard::run_shards(shards, |shard| build_shard(rows, shard, side, false))
    };
    let mut streams = Vec::with_capacity(parts.len());
    for (nodes, stream) in parts {
        for (node, adj) in nodes {
            adjacency.delta.insert(node, adj);
        }
        streams.push(stream);
    }
    adjacency.sealed.install(streams);
    adjacency.sealed.fit();
}

/// One shard's whole build: sort its row indices by `(endpoint, type)`,
/// then one [`TypedAdj`] per node from that node's runs, with the sealed
/// chunks encoded into the shard's own [`SealedStream`] when `seal` is set
/// (`false` leaves every run in the delta). The sort works the shard slice
/// in place — a shard's indices are a set, so the other consumers of a
/// shared partition never depend on their order.
fn build_shard(
    rows: &[RelRow],
    shard: &mut [usize],
    side: Side,
    seal: bool,
) -> (Vec<(NodeId, TypedAdj)>, SealedStream) {
    let endpoint = |row: &RelRow| side.endpoint(row);
    shard.sort_unstable_by(|&a, &b| {
        let (a, b) = (&rows[a], &rows[b]);
        endpoint(a)
            .cmp(&endpoint(b))
            .then(a.type_id.cmp(&b.type_id))
    });
    let mut built = Vec::new();
    let mut sealed = SealedStream::default();
    for node_run in shard.chunk_by(|&a, &b| endpoint(&rows[a]) == endpoint(&rows[b])) {
        built.push(build_node(rows, node_run, side, &mut sealed, seal));
    }
    sealed.shrink();
    (built, sealed)
}

/// One node's whole build from its `(endpoint, type)`-sorted row indices:
/// the per-type runs in one [`TypedAdj`], then the durable shape
/// (ADR-0608).
///
/// The durable shape: the build seals through its own gate — every run at
/// [`RESTORE_SEAL_HOPS`] hops or more, horizon 0 — encoding the run's
/// sorted hops directly into `sealed` rather than staging them in a delta
/// chunk to fold out again. The stream is the one the checkpoint's GC fold
/// would encode for the same hops, in the same chunk order, so a rebuilt
/// graph and a checkpoint-folded one cannot land on different layouts.
/// Both wholesale rebuilds (a restore and an aborted write's) emit it
/// here, in the one pass that derives adjacency, instead of a second
/// serial walk folding afterwards. Runs below the gate stay packed in the
/// delta.
fn build_node(
    rows: &[RelRow],
    node_run: &[usize],
    side: Side,
    sealed: &mut SealedStream,
    seal: bool,
) -> (NodeId, TypedAdj) {
    let node = side.endpoint(&rows[node_run[0]]);
    // One run per type: its type id and its hops, unsorted and keyless —
    // `TypedAdj::from_runs` derives the chunk-order key from the hops.
    let runs = node_run
        .chunk_by(|&a, &b| rows[a].type_id == rows[b].type_id)
        .map(|run| {
            let hops: Vec<Hop> = run
                .iter()
                .map(|&index| {
                    let row = &rows[index];
                    Hop {
                        ts: row.ts,
                        id: row.id,
                    }
                })
                .collect();
            (rows[run[0]].type_id, hops)
        });
    let adj = TypedAdj::from_runs(runs, |type_id, hops| {
        seal && sealed.seal_chunk(node, type_id, hops)
    });
    sealed.end_node();
    (node, adj)
}

/// Replace both adjacency pairs wholesale from the live rel rows: the
/// start side's delta keyed by each row's start, the end side's by its end,
/// with each pair's sealed table filled alongside it. Each side's pair is
/// emptied by [`build_side`] as it is built, so a rebuild cannot leave a
/// direction's stale chunks behind — this is the whole build, not a merge.
/// `rows` is read-only — the start side reads (and sorts in place) the
/// start-keyed partition `rebuild_adj` computed for every start-keyed
/// consumer, the end side partitions by its own endpoint here and drops
/// that partition before returning, and no fold that follows a rebuild
/// depends on the buffers' order.
///
/// Memory shape: the shard parts and the tables they fill coexist at
/// peak, but each node's `TypedAdj` is **moved** from its part into
/// the map, never copied — the build materializes one adjacency, not
/// two. Above it sit the rebuild's declared transients: the row buffer
/// and the index partitions (8 bytes per row per partition).
pub(super) fn adj_build(graph: &Graph, rows: &[RelRow], start_shards: &mut ShardPartition) {
    build_side(graph, rows, Side::Start, start_shards);
    let mut end_shards = shard::shard_rows(rows, |row| row.end);
    let _end_lease = end_shards.lease();
    build_side(graph, rows, Side::End, &mut end_shards);
}

impl Graph {
    /// Fold every due adjacency chunk's delta and reclaimed tombstones into
    /// its sealed stream (ADR-0551). Runs at the checkpoint (through
    /// [`Graph::gc_versions`]); a chunk below the watermark stays delta. A
    /// whole-graph rebuild does not fold here — it emits the durable shape in
    /// its own pass (ADR-0608). The node's sealed region is taken only when a
    /// chunk is due, and dropped when its last chunk recedes. The arena is
    /// compacted after the fold (ADR-0599): the fold appends the new encodings
    /// and marks the replaced spans dead, and compaction reclaims them.
    pub(super) fn compact_adjacency_at_watermark(&self, horizon: u64) {
        self.fold_adjacency_at_watermark(horizon);
        self.sealed_out.compact();
        self.sealed_in.compact();
        self.refresh_two_hop_stats();
    }

    /// The checkpoint pass's fold half, without the trailing compaction —
    /// the seam the reclaim test reads the dead ranges through before
    /// compaction reclaims them.
    pub(super) fn fold_adjacency_at_watermark(&self, horizon: u64) {
        self.out_side().fold(horizon);
        self.in_side().fold(horizon);
    }

    /// How many sealed chunks `node`'s adjacency holds on `side` — the out
    /// (`Side::Start`) or in (`Side::End`) direction — the wholesale build's
    /// emission (ADR-0608), read by the storage open tests across the crate
    /// boundary. Test seam behind the off-by-default `test-hooks` feature,
    /// never in a shipped build.
    #[cfg(feature = "test-hooks")]
    pub fn sealed_chunk_count(&self, node: NodeId, side: Side) -> usize {
        let sealed = match side {
            Side::Start => &self.sealed_out,
            Side::End => &self.sealed_in,
        };
        sealed.region(node).map_or(0, |region| region.chunk_count())
    }

    pub fn degree_out(&self, id: NodeId) -> Vec<RelId> {
        self.out_side().flatten(id)
    }

    /// Typed adjacency length without snapshot filtering. An approximate
    /// frontier for deciding whether a far-node index probe is cheaper than
    /// checking the reached neighbors. `types` resolved once at the walk's
    /// construction; the untyped filter ([`RelTypes::ids`] is `None`)
    /// counts every type.
    pub(crate) fn typed_adj_len(
        &self,
        id: NodeId,
        dir: relate_ir::Direction,
        types: &RelTypes,
    ) -> usize {
        let Some(ids) = types.ids() else {
            return self.adj_len(id, dir);
        };
        self.sides(dir)
            .map(|(side, _)| side.typed_len(id, ids.clone()))
            .sum()
    }

    /// One node's out-degree on one rel type (the typed adjacency chunk
    /// length) — the id-based core `typed_adj_len`'s per-type arm and the
    /// LABS-351 histogram maintenance both consume. No string re-interning:
    /// the caller holds the interned type id.
    pub(crate) fn out_chunk_len(&self, node: NodeId, type_id: RelTypeId) -> u64 {
        self.out_side().typed_len(node, std::iter::once(type_id)) as u64
    }

    /// One node's in-degree on one rel type (the incoming typed adjacency
    /// chunk length) — the incoming twin of [`Graph::out_chunk_len`].
    pub(crate) fn in_chunk_len(&self, node: NodeId, type_id: RelTypeId) -> u64 {
        self.in_side().typed_len(node, std::iter::once(type_id)) as u64
    }

    /// Whether every hop of `node` on `type_id` in `dir` across both delta
    /// and sealed tiers carries an integer `ts` (no missing or non-integer
    /// `ts`, so `cmp_ts_desc` order matches Cypher `ORDER BY r.ts DESC`).
    pub(crate) fn adj_all_ts_present(
        &self,
        node: NodeId,
        dir: relate_ir::Direction,
        type_id: RelTypeId,
    ) -> bool {
        self.sides(dir)
            .all(|(side, _)| side.all_ts_present(node, type_id))
    }

    /// A node's out-adjacency chunks, one `(rel type, out-degree)` pair
    /// per chunk: the module's one `(type, count)` chunk enumeration
    /// ([`hop_counts`], which the adjacency-delta estimate already
    /// consults), widened to the u64 the degree-statistic entries count
    /// in. The LABS-351 histogram maintenance
    /// ([`Graph::rebucket_added_labels`] /
    /// [`Graph::unbucket_removed_labels`]) and the admission estimate's
    /// histogram term all consult it. `Graph::incident_rels` hand-walks
    /// the same chunk map at hop granularity — the other sanctioned walk,
    /// which this accessor deliberately does not replace.
    pub(super) fn out_chunks(&self, node: NodeId) -> Vec<(RelTypeId, u64)> {
        self.out_side()
            .hop_counts(node)
            .into_iter()
            .map(|c| (c.type_id, c.hops as u64))
            .collect()
    }

    /// A node's in-adjacency chunks, one `(rel type, in-degree)` pair per
    /// chunk — the incoming twin of [`Graph::out_chunks`].
    pub(super) fn in_chunks(&self, node: NodeId) -> Vec<(RelTypeId, u64)> {
        self.in_side()
            .hop_counts(node)
            .into_iter()
            .map(|c| (c.type_id, c.hops as u64))
            .collect()
    }

    /// Adjacency length without allocation or type/overlay filtering —
    /// an approximate degree for choosing which side of an existence
    /// probe to walk (LABS-193).
    pub fn adj_len(&self, id: NodeId, dir: relate_ir::Direction) -> usize {
        self.sides(dir).map(|(side, _)| side.len(id)).sum()
    }

    pub fn degree_in(&self, id: NodeId) -> Vec<RelId> {
        self.in_side().flatten(id)
    }

    pub fn neighbors(&self, id: NodeId, dir: relate_ir::Direction) -> Vec<RelId> {
        self.neighbors_at(id, dir, self.read_ts())
    }

    /// Snapshot-visible neighbors. `types` is the name-keyed boundary
    /// spelling: it resolves once, then the walk compares interned ids
    /// ([`Self::try_for_each_neighbor_resolved_at`]). Hop ids are copied
    /// out from under the store lock before the callback runs, so a
    /// variable-length walk can re-enter this same store.
    pub fn for_each_neighbor_at<T: AsRef<str>>(
        &self,
        id: NodeId,
        dir: relate_ir::Direction,
        ts: u64,
        types: &[T],
        mut f: impl FnMut(RelId),
    ) {
        let types = self.rel_types(types);
        self.try_for_each_neighbor_resolved_at(id, dir, ts, &types, |rid| {
            f(rid);
            Ok::<(), std::convert::Infallible>(())
        })
        .expect("the closure is infallible");
    }

    /// The engine's resolved-walk core (LABS-801): every hop is a chunk
    /// lookup by interned id — no per-node interning, no string
    /// comparison. The engine's walks resolve once at their construction
    /// and come through here; the name-keyed [`Self::for_each_neighbor_at`]
    /// is the boundary's spelling.
    ///
    /// The rid-only spelling of the one walk core,
    /// [`Self::try_for_each_hop_resolved_at`]: it discards the endpoints.
    pub(crate) fn try_for_each_neighbor_resolved_at<E>(
        &self,
        id: NodeId,
        dir: relate_ir::Direction,
        ts: u64,
        types: &RelTypes,
        mut f: impl FnMut(RelId) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.try_for_each_hop_resolved_at(id, dir, ts, types, |rid, _| f(rid))
    }

    /// The resolved-walk core's hop spelling: each visible relationship
    /// with the node it reaches. The peer comes from the one version-chain
    /// read that also answers visibility — a rel walk plus a `rel_ends_at`
    /// per relationship reads the same chain twice per hop, which every
    /// walk-then-`hop` loop (the traversal kernels, the shortest-path
    /// searches) paid per followed relationship.
    pub(crate) fn try_for_each_hop_resolved_at<E>(
        &self,
        id: NodeId,
        dir: relate_ir::Direction,
        ts: u64,
        types: &RelTypes,
        mut f: impl FnMut(RelId, NodeId) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        use relate_ir::Direction;
        let mut emit = |rid: RelId, start: NodeId, end: NodeId| {
            match crate::store::hop_other(id, start, end, dir) {
                Some(peer) => f(rid, peer),
                // A hop whose resolved endpoints do not answer to `dir`
                // (a stale hop of a reused rel id) is dropped — the
                // walk + `hop` spelling this replaces did the same.
                None => Ok(()),
            }
        };
        match dir {
            Direction::Outgoing => {
                self.for_each_typed_ends(self.out_side(), id, ts, types, &mut emit)?;
            }
            Direction::Incoming => {
                self.for_each_typed_ends(self.in_side(), id, ts, types, &mut emit)?;
            }
            Direction::Both => {
                // Dedup by rel id, not endpoints: a self-loop sits in
                // both of a node's lists, and a reused rel id (WAL redo
                // replay keeps the old hop in the old end's adjacency)
                // can repeat within one list. The crate's engine-id set
                // alias — `UsedSet`, the FxHash/CoreMap rule
                // (ADR-0355 / LABS-337).
                let mut seen = crate::UsedSet::default();
                let mut dedup = |rid: RelId, start: NodeId, end: NodeId| {
                    if seen.insert(rid) {
                        emit(rid, start, end)?;
                    }
                    Ok(())
                };
                self.for_each_typed_ends(self.out_side(), id, ts, types, &mut dedup)?;
                self.for_each_typed_ends(self.in_side(), id, ts, types, &mut dedup)?;
            }
        }
        Ok(())
    }

    /// Call `f` once per batch of at most [`HOP_BATCH`] of `id`'s hops
    /// visible at `ts`, each as a [`PeerHop`], in the walk's order. The
    /// node's hop ids are copied under the adjacency guard into `buf` and
    /// the guard is dropped before any endpoint is resolved or `f` runs
    /// (`IdVec`'s lock is not re-entrant); each batch then resolves the next
    /// slice of ids' endpoints and picks the peers. `Both` reads the
    /// outgoing list, then the incoming one; a self-loop is the one rel in
    /// both lists and is recognised by its endpoints, so the incoming pass
    /// skips it instead of keeping a per-node seen set (a reused rel id
    /// repeated within one list is therefore not collapsed, as in the
    /// directed arms).
    pub(crate) fn try_for_each_hop_batch_resolved_at<E>(
        &self,
        id: NodeId,
        dir: relate_ir::Direction,
        ts: u64,
        types: &RelTypes,
        buf: &mut super::paging::HopBuf,
        mut f: impl FnMut(&[super::paging::PeerHop]) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let mut walk = super::paging::HopWalk::new(self, id, dir, ts, types.clone());
        while let Some(batch) = walk.next_batch(self, buf) {
            f(batch)?;
        }
        Ok(())
    }

    /// The one typed-chunk walk skeleton: chunk selection by the resolved
    /// type filter, one version-chain read per hop (visibility and both
    /// endpoints — `rel_ends_at` answering `Some` is the same check
    /// `rel_visible_at` makes).
    fn for_each_typed_ends<E>(
        &self,
        side: AdjSide<'_>,
        id: NodeId,
        ts: u64,
        types: &RelTypes,
        f: &mut impl FnMut(RelId, NodeId, NodeId) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.for_each_typed_ends_in(side, id, ts, types, &mut Vec::new(), f)
    }

    /// [`Self::for_each_typed_ends`] over a caller-held id buffer, so a
    /// reader that walks many nodes keeps one allocation (cleared here).
    fn for_each_typed_ends_in<E>(
        &self,
        side: AdjSide<'_>,
        id: NodeId,
        ts: u64,
        types: &RelTypes,
        ids: &mut Vec<RelId>,
        f: &mut impl FnMut(RelId, NodeId, NodeId) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        // Copy the hop ids, then drop the store guard before visiting.
        // `IdVec`'s lock is not re-entrant. The variable-length walker
        // (`pattern_walk::walk_var_length`) calls back into this same map
        // from `f`; holding the guard across that call deadlocks on the
        // second hop. The GPM machine collects each level's hops into its
        // own frame instead, but the discipline stands for every caller.
        // The walk is the delta+sealed merge at `ts` (ADR-0551), delta first.
        ids.clear();
        side.copy_hop_ids(id, ts, types, ids);
        if ids.is_empty() {
            return Ok(());
        }
        self.resolve_visible_endpoints(ids, ts, f)
    }

    /// Resolve visible endpoints for `ids` at `ts` in bounded 32-edge stack chunks,
    /// dropping the version guard before invoking `f`.
    pub(crate) fn resolve_visible_endpoints<E>(
        &self,
        ids: &[RelId],
        ts: u64,
        mut f: impl FnMut(RelId, NodeId, NodeId) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        const CHUNK: usize = 32;
        let mut resolved = [(0i64, 0i64, 0i64); CHUNK];
        for chunk in ids.chunks(CHUNK) {
            let mut len = 0usize;
            {
                let rels = self.rels.read_guard();
                for &rid in chunk {
                    if let Some(vers) = rels.get(&rid) {
                        if let Some(v) = visible_version(vers, ts) {
                            resolved[len] = (rid, v.live.start, v.live.end);
                            len += 1;
                        }
                    }
                }
            }
            for &(rid, start, end) in &resolved[..len] {
                f(rid, start, end)?;
            }
        }
        Ok(())
    }

    pub fn neighbors_at(&self, id: NodeId, dir: relate_ir::Direction, ts: u64) -> Vec<RelId> {
        let mut out = Vec::new();
        self.for_each_neighbor_at(id, dir, ts, &[] as &[String], |rid| out.push(rid));
        out
    }
}
