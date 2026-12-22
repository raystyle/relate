//! The sealed tier's arena (ADR-0599): one graph-level, node-major `Vec<u8>`
//! of every folded chunk's encoded stream, addressed by per-node spans of
//! 12-byte entries, with the versioned tombstones that filter the streams.
//! Split out of `adjacency/mod.rs` (the fold constants, the stream merge and
//! the reclaim stay there with the delta's vocabulary).
//!
//! The tier sits behind one lock; a read is a shared lock, a write an
//! exclusive one. A fold appends the new encoding and marks the replaced
//! range dead; compaction re-lays the live streams and re-indexes the spans.

use std::collections::HashSet;
use std::mem::size_of;
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use relate_core::{NodeId, RelId};
use relate_names::RelTypeId;

use crate::hash_seed::IdMap;
use crate::memory::{
    fit_exact, fit_reserved, id_map_growth, id_map_heap, reserved_len, vec_heap, vec_heap_exact,
};

use super::codec;
use super::span_table::{SpanTable, MAX_SPAN_TYPES};
use super::Hop;

/// What superseded a sealed position. The fold needs it: a deleted row has
/// no successor hop, a repositioned one is still live at its delta hop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Supersede {
    /// The row was deleted.
    Deleted,
    /// A ts update moved the row to a new hop.
    Repositioned,
}

/// One superseded or deleted sealed position: the hop id and two version
/// stamps. `xmax` is when the sealed position was superseded; `deleted` is
/// when the id's delta hop was deleted. A delete after a reposition needs
/// both: the sealed position is gone from the reposition on, while the
/// relocated delta hop stays readable until the delete. A snapshot older
/// than a stamp still sees what it hides, so the tombstone is versioned like
/// a version chain's `xmax`. Ids are monotonic and never reused, so the id
/// alone names the hop (ADR-0551 §Invariants).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tombstone {
    pub id: RelId,
    /// When the sealed position was superseded (a reposition or a delete);
    /// `hidden_at` filters the sealed stream on it.
    pub xmax: u64,
    /// When the id's delta hop was deleted; `None` while a reposition keeps
    /// it live. The reclaim drops the delta hop on it.
    pub deleted: Option<u64>,
}

/// A tombstone's two version stamps — the map's value half; the id it
/// answers to is the key (ADR-0850). The fold boundary's [`Tombstone`]
/// carries the id beside them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TombstoneStamps {
    xmax: u64,
    deleted: Option<u64>,
}

impl TombstoneStamps {
    /// Reclaimable at `horizon` (ADR-0551): the sealed position or the
    /// delta hop it hides is at or below it. The one spelling of the
    /// rule — every reclaimability probe routes here.
    fn dead_at(&self, horizon: u64) -> bool {
        self.xmax <= horizon || self.deleted.is_some_and(|d| d <= horizon)
    }
}

/// The column aggregate of [`TombstoneStamps::dead_at`] — the "holds a
/// reclaimable tombstone" probe both the region's `reclaimable` and the
/// fold's region-only sweep read (the alias cannot host an inherent impl).
fn any_dead_at(column: &TombstoneColumn, horizon: u64) -> bool {
    column.values().any(|t| t.dead_at(horizon))
}

/// The one "the fold's streamless reclaim would modify this entry" rule,
/// read by the sweep's candidate walk and by the reclaim itself.
fn streamless_reclaimable(entry: Entry, column: &TombstoneColumn, horizon: u64) -> bool {
    !entry.has_stream() && any_dead_at(column, horizon)
}

/// One entry's tombstones, keyed by relationship id (ADR-0850): the
/// delete path's dedupe, the price path's freshness probe and the read
/// path's filter are one lookup each, never a scan of the entry's history.
pub(crate) type TombstoneColumn = IdMap<RelId, TombstoneStamps>;

/// One tombstone slot's bucket stride — key, stamps and hashbrown's
/// control byte — owned beside the type, so the layout the chunk's floor
/// and growth terms price is stated once.
pub(crate) fn tombstone_bucket_stride() -> u64 {
    (size_of::<RelId>() + size_of::<TombstoneStamps>() + 1) as u64
}

/// One sealed chunk's fixed header in the arena (ADR-0599): its rel type,
/// the offset of its encoded stream in [`SealedArena`]'s bytes, and its hop
/// count. Twelve bytes — the codec's own leading `u32` hop-count header is
/// gone (the count rides here), and the stream the `off` points at leads
/// with the first raw id. Entries sit type-sorted inside their node's span,
/// so a `(node, type)` lookup is a binary search, not a linear scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub type_id: RelTypeId,
    pub off: u32,
    pub hops: u32,
}

impl Entry {
    /// Whether the entry holds a stream — the one spelling of the fact
    /// `mark_dead`, the compaction walk and `stream_of` all key on.
    pub(super) fn has_stream(self) -> bool {
        self.hops > 0
    }
}

/// One direction's sealed tier (ADR-0551 / ADR-0599): a graph-level,
/// node-major arena of every folded chunk's encoded stream, a dense
/// id-indexed span table into a shared 12-byte entry array, and the
/// versioned tombstones that filter the streams. A node that never folds has
/// no entry and pays nothing.
///
/// The whole tier sits behind one lock; a read is a shared lock, a write an
/// exclusive one. Callers reach a node's slice through [`SealedArena::region`],
/// a cheap `Copy` handle that re-locks per access — the lock is never held
/// across a hop callback, so a re-entrant walk ([`crate::graph::Graph`]'s
/// neighbor iteration) cannot deadlock on it.
pub(crate) struct SealedArena {
    store: RwLock<ArenaStore>,
}

impl Default for SealedArena {
    fn default() -> Self {
        Self {
            store: RwLock::new(ArenaStore::default()),
        }
    }
}

impl std::fmt::Debug for SealedArena {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.read();
        let nodes = s.spans.live_node_count();
        f.debug_struct("SealedArena")
            .field("nodes", &nodes)
            .field("entries", &s.entries.len())
            .field("arena_bytes", &s.bytes.len())
            .finish()
    }
}

/// The sealed tier's floor split (ADR-0599): the arena byte buffer, the
/// addressing structures around it, and the dead arena bytes awaiting
/// compaction. The heap census's per-side sealed terms; `arena + index` is
/// the tier's whole floor, `dead` a subset of `arena`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SealedTierBytes {
    pub arena: u64,
    pub index: u64,
    /// The dead arena ranges' share — emitted in a research-feature
    /// build only, the heap census its one reader.
    #[cfg(feature = "research")]
    pub dead: u64,
}

/// One shard's sealed output of a wholesale build (ADR-0608): the encoded
/// streams in a buffer of its own and the entries addressing them, built
/// off the arena's lock and laid in by [`SealedArena::install`]. Offsets are
/// local to the shard's buffer until the install rebases them.
#[derive(Default)]
pub(crate) struct SealedStream {
    bytes: Vec<u8>,
    /// `(node, entry)`, a node's entries contiguous and — once
    /// [`Self::end_node`] runs — type-sorted, as the arena's span wants.
    entries: Vec<(NodeId, Entry)>,
    /// Where the node being built starts in `entries`.
    node_start: usize,
}

impl SealedStream {
    /// Encode `hops` (in `cmp_ts_desc` order) straight into this stream as
    /// `node`'s `type_id` chunk. `false` leaves the stream as it was: the
    /// node's span is at its `u16` length wall, or the stream's bytes plus
    /// the encoded chunk would cross the arena's 4 GiB wall, and the chunk
    /// stays delta (ADR-0599).
    pub(crate) fn seal_chunk(&mut self, node: NodeId, type_id: RelTypeId, hops: &[Hop]) -> bool {
        if self.entries.len() - self.node_start >= MAX_SPAN_TYPES {
            return false;
        }
        let encoded = codec::encode_chunk(hops);
        if !arena_admits(self.bytes.len() as u64, encoded.len() as u64) {
            return false;
        }
        let entry = Entry {
            type_id,
            off: arena_offset(self.bytes.len()),
            hops: hop_count(hops.len()),
        };
        self.bytes.extend_from_slice(&encoded);
        self.entries.push((node, entry));
        true
    }

    /// Close the node being built: type-sort its entries, the order its
    /// span binary-searches.
    pub(crate) fn end_node(&mut self) {
        self.entries[self.node_start..].sort_unstable_by_key(|(_, entry)| entry.type_id);
        self.node_start = self.entries.len();
    }

    /// Release the buffer's slack, so the shard parts that coexist with
    /// the arena at peak hold the encoded length and no more.
    pub(crate) fn shrink(&mut self) {
        self.bytes.shrink_to_fit();
        self.entries.shrink_to_fit();
    }
}

/// The arena's inner state, behind [`SealedArena`]'s lock.
#[derive(Default)]
struct ArenaStore {
    /// Every folded chunk's encoded stream, node-major; a fold appends.
    bytes: Vec<u8>,
    /// The 12-byte entries, grouped into per-node spans (type-sorted inside).
    entries: Vec<Entry>,
    /// Each entry's id-keyed tombstones (ADR-0850), a parallel column so
    /// the header stays exactly 12 bytes. Same length as `entries`, kept
    /// in lockstep.
    tombstones: Vec<TombstoneColumn>,
    /// The per-node span table (ADR-0599): each node's live entry range,
    /// the wide-id side map, and the shift scans' high-water start.
    spans: SpanTable,
    /// The dead arena bytes awaiting compaction (ADR-0599): the sum of
    /// every replaced stream's length. The ranges themselves are never
    /// read — the compaction walk re-derives the live layout — so only
    /// the sum is kept.
    dead_bytes: u64,
}

/// The arena's 4 GiB admission wall: whether `arena_bytes` plus a
/// write's `growth` still fits the `u32` offset space — the one
/// predicate the under-lock recheck and the admission pre-check both
/// consult.
pub(crate) fn arena_admits(arena_bytes: u64, growth: u64) -> bool {
    arena_bytes.saturating_add(growth) <= arena_wall()
}

/// The wall's bound: the `u32` offset space, or a lower one a test pins.
fn arena_wall() -> u64 {
    #[cfg(test)]
    {
        if let Some(wall) = WALL_OVERRIDE.with(std::cell::Cell::get) {
            return wall;
        }
    }
    u32::MAX as u64
}

#[cfg(test)]
thread_local! {
    /// The wall a test pins on this thread (see [`with_arena_wall`]).
    static WALL_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with the arena wall lowered to `wall` on this thread, restoring
/// the previous one afterwards. A real 4 GiB build is not a unit test, so a
/// wholesale build past the wall is driven through this seam; the override
/// is per-thread, so it holds for every shard that runs inline on it.
#[cfg(test)]
pub(crate) fn with_arena_wall<R>(wall: u64, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<u64>);
    impl Drop for Reset {
        fn drop(&mut self) {
            WALL_OVERRIDE.with(|w| w.set(self.0));
        }
    }
    let _reset = Reset(WALL_OVERRIDE.with(|w| w.replace(Some(wall))));
    f()
}

/// Whether the given shard streams, laid end to end, keep the arena under
/// the wall. Each stream checks only its own bytes as it seals, so this is
/// the wholesale build's admission for their sum.
pub(crate) fn streams_admit<'a>(streams: impl IntoIterator<Item = &'a SealedStream>) -> bool {
    let total: u64 = streams.into_iter().map(|s| s.bytes.len() as u64).sum();
    arena_admits(0, total)
}

/// An arena byte length at the `u32` offset field's structural boundary —
/// the 4 GiB wall — checked, never truncated. The one spelling every
/// writer of an entry's stream offset routes through.
fn arena_offset(len: usize) -> u32 {
    u32::try_from(len).expect("the arena stays under 4 GiB")
}

/// A chunk's hop count at the `u32` field's structural boundary — checked,
/// never truncated. The one spelling the arena entry and the page header
/// both route through.
pub(crate) fn hop_count(len: usize) -> u32 {
    u32::try_from(len).expect("an adjacency chunk holds at most u32::MAX hops")
}

impl ArenaStore {
    fn range_of(&self, node: NodeId) -> std::ops::Range<usize> {
        self.spans.of(node).range()
    }

    /// The entry index of `type_id` in `node`'s span, or `None`.
    fn entry_index(&self, node: NodeId, type_id: RelTypeId) -> Option<usize> {
        self.span_search(node, type_id).ok()
    }

    /// Physical hop count of `node`'s `type_id` sealed chunk — no decode.
    #[inline]
    fn chunk_len(&self, node: NodeId, type_id: RelTypeId) -> usize {
        self.entry_index(node, type_id)
            .map_or(0, |i| self.entries[i].hops as usize)
    }

    /// Whether every hop in `node`'s `type_id` sealed chunk carries an integer
    /// `ts` — delegates the bitmap layout check to [`codec::all_ts_present`].
    #[inline]
    fn chunk_all_ts_present(&self, node: NodeId, type_id: RelTypeId) -> bool {
        let Some(i) = self.entry_index(node, type_id) else {
            return true;
        };
        let e = self.entries[i];
        codec::all_ts_present(&self.bytes[e.off as usize..], e.hops as usize)
    }

    /// The hop stream `node`'s `type_id` holds, decoded and with tombstones
    /// hidden at `ts` dropped.
    fn visible_hops(&self, node: NodeId, type_id: RelTypeId, ts: u64) -> Vec<Hop> {
        let Some(i) = self.entry_index(node, type_id) else {
            return Vec::new();
        };
        let e = self.entries[i];
        let mut hops = codec::decode_chunk(self.stream_of(i), e.hops as usize);
        let tombstones = &self.tombstones[i];
        if !tombstones.is_empty() {
            hops.retain(|h| tombstones.get(&h.id).is_none_or(|t| t.xmax > ts));
        }
        hops
    }

    /// Search `node`'s span for `type_id` — the one type-sorted lookup,
    /// returning the entry's absolute index or the position its type
    /// sorts at. A hole span's range is empty and its `Err` is never
    /// read: the founding arm computes its own tail position, and
    /// `entry_index` keeps only the `Ok`.
    fn span_search(&self, node: NodeId, type_id: RelTypeId) -> Result<usize, usize> {
        let r = self.range_of(node);
        match self.entries[r.clone()].binary_search_by_key(&type_id, |e| e.type_id) {
            Ok(i) => Ok(r.start + i),
            Err(i) => Err(r.start + i),
        }
    }

    /// The bytes of entry `i`'s stream.
    fn stream_of(&self, i: usize) -> &[u8] {
        let e = self.entries[i];
        let off = e.off as usize;
        &self.bytes[off..off + codec::stream_len(&self.bytes[off..], e.hops as usize)]
    }

    /// Mark entry `i`'s stream dead: its bytes are reclaimed at the next
    /// compaction. The stream length comes from the one reader,
    /// [`ArenaStore::stream_of`].
    fn mark_dead(&mut self, i: usize) {
        let e = self.entries[i];
        if !e.has_stream() {
            return;
        }
        let len = self.stream_of(i).len();
        debug_assert!(
            arena_admits(e.off as u64, len as u64),
            "a dead stream stays under the arena wall"
        );
        self.dead_bytes += len as u64;
    }

    /// Overwrite entry `i`, marking the entry it replaces dead first —
    /// a founded entry's zero-hop placeholder tallies nothing.
    fn replace_entry(&mut self, i: usize, entry: Entry) {
        self.mark_dead(i);
        self.entries[i] = entry;
    }

    /// Insert a new zero-hop entry into `node`'s span, keeping it
    /// type-sorted and shifting every later node's span. Returns the index.
    fn insert_entry(&mut self, node: NodeId, type_id: RelTypeId) -> usize {
        let s = self.spans.of(node);
        if !s.is_live() {
            // A fresh span at the array's tail: no live span starts at or
            // after it, so there is nothing to shift.
            let idx = self.entries.len();
            self.insert_columns(idx, type_id);
            self.spans.set(node, idx, 1);
            return idx;
        }
        let pos = self
            .span_search(node, type_id)
            .expect_err("a founded type sorts to a gap in its live span");
        self.insert_columns(pos, type_id);
        // The span grows by one entry, shifting what its own bound says.
        self.spans.grow(node);
        pos
    }

    /// Insert a zero-hop entry and its tombstone slot at `pos` — the
    /// columns stay in lockstep through this one writer, an append
    /// included (`pos == entries.len()`).
    fn insert_columns(&mut self, pos: usize, type_id: RelTypeId) {
        self.entries.insert(
            pos,
            Entry {
                type_id,
                off: 0,
                hops: 0,
            },
        );
        self.tombstones.insert(pos, TombstoneColumn::default());
        fit_reserved(&mut self.entries);
        fit_reserved(&mut self.tombstones);
    }

    /// Drop the entry and its tombstone slot at `i` — the removal half of
    /// the columns' lockstep.
    fn remove_columns(&mut self, i: usize) {
        self.entries.remove(i);
        self.tombstones.remove(i);
        fit_reserved(&mut self.entries);
        fit_reserved(&mut self.tombstones);
    }

    /// Remove entry `i` from `node`'s span, shifting every later node's
    /// span. The removed entry's stream dies with it — the tally is
    /// taken here, under the same lock, so no removal path can drop
    /// bytes from the exact-reclaim accounting.
    fn remove_entry(&mut self, node: NodeId, i: usize) {
        self.mark_dead(i);
        self.remove_columns(i);
        // The span loses one entry, shifting what its own bound says.
        self.spans.shrink(node);
    }

    /// Store one type's stream and tombstones, or drop the type's entry when
    /// both are empty (a fully reclaimed chunk keeps no slot). A fold appends
    /// the new encoding and marks the replaced range dead. Returns whether
    /// it wrote: the field walls are checked here, under the store's one
    /// write lock — a founding needs a span slot under the `u16` length and
    /// the appended stream must keep the arena under the `u32` offset — so
    /// concurrent shard folds cannot pass a check and then cross the wall
    /// behind each other's backs. `false` leaves the tier exactly as it
    /// was; the caller keeps the chunk in the delta tier (ADR-0599).
    fn put_chunk(
        &mut self,
        node: NodeId,
        type_id: RelTypeId,
        hops: &[Hop],
        tombstones: Vec<Tombstone>,
    ) -> bool {
        let existing = self.entry_index(node, type_id);
        if hops.is_empty() && tombstones.is_empty() {
            if let Some(i) = existing {
                // The stream's bytes die with the entry — remove_entry
                // takes the tally, so nothing vanishes from the arena
                // without ever being dead.
                self.remove_entry(node, i);
            }
            return true;
        }
        let stream = codec::encode_chunk(hops);
        // The walls under this lock, in the same spelling the fold's
        // pre-check uses: a founding needs a span slot, and the stream —
        // at the codec's own bound — must keep the arena under the offset.
        if existing.is_none() && !self.spans.has_room_for_type(node) {
            return false;
        }
        if !arena_admits(self.bytes.len() as u64, stream.len() as u64) {
            return false;
        }
        // The stream offset at the u32 field's structural boundary; a
        // tombstone-only chunk holds no stream, so its entry's offset is
        // the zero it is defined to hold rather than a fabricated length.
        let off = if hops.is_empty() {
            0
        } else {
            arena_offset(self.bytes.len())
        };
        self.bytes.extend_from_slice(&stream);
        let entry = Entry {
            type_id,
            off,
            hops: hop_count(hops.len()),
        };
        let i = existing.unwrap_or_else(|| self.insert_entry(node, type_id));
        self.replace_entry(i, entry);
        self.tombstones[i] = tombstones
            .into_iter()
            .map(|t| {
                (
                    t.id,
                    TombstoneStamps {
                        xmax: t.xmax,
                        deleted: t.deleted,
                    },
                )
            })
            .collect();
        true
    }

    /// Record `id`'s sealed position as superseded at `ts`, creating a
    /// zero-hop entry on demand so a never-sealed type's tombstone has a
    /// home (ADR-0551).
    fn tombstone_deleted(
        &mut self,
        node: NodeId,
        type_id: RelTypeId,
        id: RelId,
        ts: u64,
        supersede: Supersede,
    ) {
        let deleted = match supersede {
            Supersede::Deleted => Some(ts),
            Supersede::Repositioned => None,
        };
        let i = match self.entry_index(node, type_id) {
            Some(i) => i,
            // A founding at the span wall leaves the tombstone out of the
            // tier (ADR-0599): a never-sealed type's hop is retired by the
            // version map, and a tombstone that names no sealed position is
            // dropped by the fold anyway (ADR-0551) — so a store whose span
            // the build clamped keeps answering its deletes, where the
            // founding would die in the write guard.
            None if !self.spans.has_room_for_type(node) => return,
            None => self.insert_entry(node, type_id),
        };
        let stamps = &mut self.tombstones[i];
        match stamps.entry(id) {
            std::collections::hash_map::Entry::Occupied(mut e) => {
                if deleted.is_some() {
                    e.get_mut().deleted = deleted;
                }
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(TombstoneStamps { xmax: ts, deleted });
            }
        }
    }

    /// Reclaim the dead tombstones of `node`'s streamless entries
    /// (ADR-0850): the commit-time reclaim dropped the delta entry, so no
    /// delta hop survives for a tombstone to hide — an entry whose
    /// tombstones are all dead at `horizon` drops outright, as the fold's
    /// zero-hop reclaim arm does for chunk-driven nodes. One write guard,
    /// indices descending so a removal never re-searches.
    fn reclaim_streamless(&mut self, node: NodeId, horizon: u64) {
        for i in self.range_of(node).rev() {
            if !streamless_reclaimable(self.entries[i], &self.tombstones[i], horizon) {
                continue;
            }
            // Retain in place: the map is the column, no round-trip
            // through the fold boundary's `Vec<Tombstone>`.
            self.tombstones[i].retain(|_, t| !t.dead_at(horizon));
            if self.tombstones[i].is_empty() {
                // The drop arm of `put_chunk`: a streamless entry with no
                // tombstones leaves nothing behind.
                self.remove_entry(node, i);
            }
        }
    }

    /// Reclaim the arena's dead data (ADR-0599): drop the dead bytes by
    /// re-laying the live streams in entry order — each entry's new
    /// offset written back in place — and trim the dense span array's
    /// trailing holes.
    fn compact(&mut self) {
        // Nothing dead means nothing to reclaim and the layout is already
        // the compact one — a store that never folded past a replacement
        // keeps the node-major layout its build left, so the re-layout
        // would copy every live stream for nothing. The fit still runs:
        // the arena is charged at its exact length, and a push-grown
        // buffer left unfitted would be charged less than it holds.
        // Only the byte buffer accrues dead data — a replaced stream's
        // range — and the dense span array its trailing holes: the entry
        // column and the tombstones carry live slots only (a removal
        // deletes, a replacement overwrites), so the compaction re-lays
        // the buffer in place, writing each surviving stream's new offset
        // back into its entry, and trims the span tail.
        let dead_bytes = self.dead_bytes;
        if dead_bytes > 0 {
            let before = self.bytes.len() as u64;
            // The dead bytes are a share of the buffer — the tally stays at
            // or under its length, checked here so a corrupt tally refuses
            // rather than under-sizing the replacement.
            let live = self
                .bytes
                .len()
                .checked_sub(dead_bytes as usize)
                .expect("the dead tally stays at or under the arena's length");
            let mut bytes = Vec::with_capacity(live);
            for i in 0..self.entries.len() {
                let e = self.entries[i];
                if !e.has_stream() {
                    continue;
                }
                let off = arena_offset(bytes.len());
                bytes.extend_from_slice(self.stream_of(i));
                // The write-back lands after the copy, and every later entry
                // still holds the offset it was laid at.
                self.entries[i].off = off;
            }
            debug_assert_eq!(
                before - bytes.len() as u64,
                dead_bytes,
                "compaction reclaims exactly the dead bytes"
            );
            self.bytes = bytes;
            self.dead_bytes = 0;
        }
        self.spans.trim_tail();
        self.fit();
    }

    /// Lay a wholesale build's shard streams into this cleared arena, shard
    /// after shard (ADR-0599 / ADR-0608). Every buffer is reserved once, at
    /// the size [`Self::fit`] lands it at — the byte buffer exact, the entry
    /// and tombstone columns at their reservation, the span table's dense
    /// array on its ladder — so the fit that follows copies nothing.
    fn install(&mut self, streams: Vec<SealedStream>) {
        debug_assert!(
            self.bytes.is_empty() && self.entries.is_empty(),
            "a wholesale install lands in a cleared arena"
        );
        let total_bytes: usize = streams.iter().map(|s| s.bytes.len()).sum();
        let total_entries: usize = streams.iter().map(|s| s.entries.len()).sum();
        // The wall the build's caller checks before it installs (see
        // `streams_admit`): an over-wall build never reaches this lay-out.
        debug_assert!(
            arena_admits(0, total_bytes as u64),
            "the arena stays under 4 GiB"
        );
        self.bytes.reserve_exact(total_bytes);
        self.entries.reserve_exact(reserved_len(total_entries));
        self.tombstones.reserve_exact(reserved_len(total_entries));
        let widest = streams
            .iter()
            .flat_map(|s| &s.entries)
            .map(|&(node, _)| node)
            .max();
        if let Some(node) = widest {
            self.spans.reserve_for(node);
        }
        for stream in streams {
            let base = arena_offset(self.bytes.len());
            self.bytes.extend_from_slice(&stream.bytes);
            for node_entries in stream.entries.chunk_by(|a, b| a.0 == b.0) {
                let start = self.entries.len();
                self.entries
                    .extend(node_entries.iter().map(|&(_, entry)| Entry {
                        off: base + entry.off,
                        ..entry
                    }));
                self.spans.set(node_entries[0].0, start, node_entries.len());
            }
        }
        self.tombstones
            .resize_with(self.entries.len(), TombstoneColumn::default);
    }

    /// Re-fit every buffer to the size its floor charges: the arena's byte
    /// buffer exact ([`vec_heap_exact`]), the push-grown vectors at their
    /// reservation. After a compaction, and after a wholesale build's
    /// install, which reserves them exactly (ADR-0599 / ADR-0608).
    fn fit(&mut self) {
        fit_exact(&mut self.bytes);
        fit_reserved(&mut self.entries);
        fit_reserved(&mut self.tombstones);
        self.spans.fit();
    }

    /// The arena byte buffer charged at its exact encoded length (ADR-0599).
    fn arena_bytes(&self) -> u64 {
        vec_heap_exact(self.bytes.len(), 1)
    }

    /// The entry array and the tombstone column it indexes, the tombstone
    /// column's per-entry maps included (charged at their live capacity,
    /// ADR-0850).
    fn entry_bytes(&self) -> u64 {
        vec_heap(self.entries.len(), size_of::<Entry>() as u64)
            + vec_heap(self.tombstones.len(), size_of::<TombstoneColumn>() as u64)
            + self
                .tombstones
                .iter()
                .map(|t| id_map_heap(t.capacity(), tombstone_bucket_stride()))
                .sum::<u64>()
    }

    /// The whole tier's reserved heap minus the span table: the arena
    /// byte buffer, the entry array, and the tombstone column — the test
    /// oracle's split of [`SealedArena::tier_bytes`]; the dead bytes are
    /// the scalar [`ArenaStore::dead_bytes`], not a heap term.
    #[cfg(test)]
    fn floor_bytes(&self) -> u64 {
        self.arena_bytes() + self.entry_bytes()
    }
}

impl SealedArena {
    fn read(&self) -> RwLockReadGuard<'_, ArenaStore> {
        self.store.read().expect("sealed arena lock")
    }

    /// Acquire one shared read guard over the arena for batched morsel lookups.
    pub(crate) fn read_guard(&self) -> ArenaReadGuard<'_> {
        ArenaReadGuard(self.read())
    }

    fn write(&self) -> RwLockWriteGuard<'_, ArenaStore> {
        self.store.write().expect("sealed arena lock")
    }

    /// The node's sealed region — a cheap handle that re-locks per access —
    /// or `None` when the node has no sealed chunk.
    pub(crate) fn region(&self, node: NodeId) -> Option<SealedRegion<'_>> {
        if self.read().spans.of(node).len == 0 {
            None
        } else {
            Some(SealedRegion { arena: self, node })
        }
    }

    /// The node's sealed region, always — the fold's and the delete's path,
    /// which creates the region when it is absent. The handle re-locks per
    /// access, so a no-entry node reads empty until a write lands.
    pub(crate) fn region_or_default(&self, node: NodeId) -> SealedRegion<'_> {
        SealedRegion { arena: self, node }
    }

    /// Record a versioned tombstone for a hop the write superseded (ADR-0551),
    /// creating the node's zero-hop entry on demand.
    pub(crate) fn tombstone_deleted(
        &self,
        node: NodeId,
        type_id: RelTypeId,
        id: RelId,
        ts: u64,
        supersede: Supersede,
    ) {
        self.write()
            .tombstone_deleted(node, type_id, id, ts, supersede);
    }

    /// The tier's reserved heap minus the span table — the arena bytes and
    /// the entry column. [`Self::array_bytes`] carries the span table
    /// beside it, so the two compose the whole tier (the heap census's
    /// `arena` and `index` split); the dead bytes are the scalar
    /// [`ArenaStore::dead_bytes`], not a heap term.
    #[cfg(test)]
    pub(crate) fn floor_bytes(&self) -> u64 {
        self.read().floor_bytes()
    }

    /// Reserved bytes of the span table — the dense array plus one side-map
    /// entry per wide id (the span-table share of the heap census's sealed
    /// `index_bytes`).
    #[cfg(test)]
    pub(crate) fn array_bytes(&self) -> u64 {
        self.read().spans.table_bytes()
    }

    /// The arena byte buffer at its exact encoded length — the admission
    /// term of the `u32` entry-offset bound (ADR-0599).
    pub(crate) fn arena_bytes(&self) -> u64 {
        self.read().arena_bytes()
    }

    /// Dense span length, holes included.
    pub(crate) fn span(&self) -> usize {
        self.read().spans.len()
    }

    /// `(entries, tombstones)` — the two lengths the entry-column growth term
    /// rides.
    pub(crate) fn entry_counts(&self) -> (usize, usize) {
        let s = self.read();
        (s.entries.len(), s.tombstones.len())
    }

    /// Every node whose span holds a streamless entry with a tombstone
    /// dead at `horizon` — the tier's own candidate list for the fold's
    /// streamless reclaim (ADR-0850), under the one read guard. Whether
    /// the node also holds a delta entry is the caller's question (its
    /// store, its lock).
    pub(crate) fn streamless_reclaimable_nodes(&self, horizon: u64) -> Vec<NodeId> {
        let s = self.read();
        s.spans
            .live_spans()
            .filter_map(|(node, span)| {
                s.entries[span.range()]
                    .iter()
                    .zip(&s.tombstones[span.range()])
                    .any(|(e, tombstones)| streamless_reclaimable(*e, tombstones, horizon))
                    .then_some(node)
            })
            .collect()
    }

    /// The tier's floor split (ADR-0599) — the one composition of the
    /// tier's whole floor, which the recount's floor and the heap census
    /// both read: the arena byte buffer charged at its exact encoded
    /// length, the addressing structures around it — the entry array, the
    /// tombstone column, the span table, and the side map — and, in a
    /// research-feature build, the dead arena bytes awaiting compaction
    /// ([`ArenaStore::dead_bytes`]), the share of `arena` the next
    /// checkpoint fold reclaims.
    pub(crate) fn tier_bytes(&self) -> SealedTierBytes {
        let s = self.read();
        SealedTierBytes {
            arena: s.arena_bytes(),
            index: s.entry_bytes() + s.spans.table_bytes(),
            #[cfg(feature = "research")]
            dead: s.dead_bytes,
        }
    }

    pub(crate) fn clear(&self) {
        // The whole state is replaced, not reset field by field: a
        // hand-listed reset already drifted once in this file's history
        // (it dropped the dead ranges).
        *self.write() = ArenaStore::default();
    }

    /// The arena's live byte length and its dead ranges' byte sum — the
    /// before/after pair the fully-reclaimed-chunk test asserts around
    /// compaction (ADR-0599's exact-reclaim invariant).
    #[cfg(test)]
    pub(crate) fn reclaim_pair(&self) -> (u64, u64) {
        let s = self.read();
        (s.bytes.len() as u64, s.dead_bytes)
    }

    /// Compact the arena: drop the dead ranges and re-lay the live streams
    /// node-major. Rides the checkpoint fold (ADR-0599).
    pub(crate) fn compact(&self) {
        self.write().compact();
    }

    /// Lay a wholesale build's shard streams into the cleared arena under
    /// one write lock, the build's only touch of it (ADR-0608).
    pub(crate) fn install(&self, streams: Vec<SealedStream>) {
        self.write().install(streams);
    }

    /// Fit the arena's buffers to the exact sizes its floor charges.
    pub(crate) fn fit(&self) {
        self.write().fit();
    }

    /// The four buffers' addresses, and the byte buffer's capacity and
    /// length — what a fit that copies nothing leaves unchanged.
    #[cfg(test)]
    pub(crate) fn buffer_probe(&self) -> ([usize; 4], usize, usize) {
        let s = self.read();
        let ptrs = [
            s.bytes.as_ptr() as usize,
            s.entries.as_ptr() as usize,
            s.tombstones.as_ptr() as usize,
            s.spans.as_ptr() as usize,
        ];
        (ptrs, s.bytes.capacity(), s.bytes.len())
    }

    /// Assert every buffer holds exactly the capacity its floor charges — the
    /// byte buffer at its exact length ([`vec_heap_exact`]), the push-grown
    /// vectors at their reservation, the per-entry tombstone maps on a
    /// ladder rung at or above their length (ADR-0850): the fold's in-place
    /// `retain` shrinks a map's length without re-laddering its array, and
    /// the floor charges the live capacity either way. Returns the count of
    /// entries with a non-empty tombstone map.
    #[cfg(test)]
    pub(crate) fn assert_fit(&self) -> usize {
        fn assert_capacity<T>(v: &Vec<T>, want: usize, what: &str) {
            assert_eq!(v.capacity(), want, "{what} holds its reservation");
        }
        let s = self.read();
        assert_capacity(&s.bytes, s.bytes.len(), "the arena byte buffer (exact)");
        assert_capacity(&s.entries, reserved_len(s.entries.len()), "the entry array");
        assert_capacity(
            &s.tombstones,
            reserved_len(s.tombstones.len()),
            "the tombstone column",
        );
        for t in &s.tombstones {
            // On a ladder rung at or above the length's rung: the fold's
            // in-place `retain` shrinks a map's length without
            // re-laddering its array, and the floor charges the live
            // capacity either way.
            assert!(t.capacity() >= t.len());
            assert_eq!(
                t.capacity(),
                crate::memory::id_map_capacity(t.capacity()),
                "a tombstone map sits on a ladder rung (len {}, cap {})",
                t.len(),
                t.capacity()
            );
        }
        s.spans.assert_fit();
        s.tombstones.iter().filter(|t| !t.is_empty()).count()
    }
}

mod region;
pub(crate) use region::{ArenaReadGuard, SealedRegion};
