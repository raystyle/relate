//! Per-query lazy sorted CSR cache, multi-way galloping intersection, and exact
//! parallel-edge multiplicity accounting for WCOJ `Intersect` (ADR-0749).

use std::mem::size_of;
use std::ops::ControlFlow;
use std::rc::Rc;

use relate_core::{NodeId, RelId, Result};
use relate_ir::Direction;
use relate_names::SmallName;

use crate::graph::{AdjReadGuards, PeerHop, RelReadGuard};
use crate::hash_seed::IdMap;
use crate::overlay::{ExecGraph, RetainedTotal};
use crate::store::RelTypes;
use crate::UsedSet;

/// Soft entry cap on the per-query lazy sorted CSR cache (~4 MiB of `PeerHop`).
/// Entries beyond this cap are returned as transient charged [`LoadedSlice`]s
/// released when the level finishes, keeping peak memory bounded (ADR-0463, ADR-0555).
pub(super) const MAX_CSR_CACHE_ENTRIES: usize = 262_144;

struct TypeSlot {
    key: Vec<SmallName>,
    resolved: RelTypes,
}

/// Deduplicated relationship type filters shared across pattern edges.
pub(super) struct TypeTable {
    slots: Vec<TypeSlot>,
}

impl TypeTable {
    pub(super) fn new() -> Self {
        Self { slots: Vec::new() }
    }

    pub(super) fn intern(
        &mut self,
        graph: &ExecGraph<'_>,
        rel: &relate_ir::RelPattern,
    ) -> Result<u16> {
        let mut names: Vec<SmallName> = rel.type_names().cloned().collect();
        names.sort_unstable();
        names.dedup();
        if let Some(pos) = self.slots.iter().position(|s| s.key == names) {
            return u16::try_from(pos).map_err(|_| {
                relate_core::Error::Semantic(
                    "pattern has more than 65535 distinct relationship type filters".into(),
                )
            });
        }
        let slot = u16::try_from(self.slots.len()).map_err(|_| {
            relate_core::Error::Semantic(
                "pattern has more than 65535 distinct relationship type filters".into(),
            )
        })?;
        self.slots.push(TypeSlot {
            key: names,
            resolved: graph.rel_types_of(rel),
        });
        Ok(slot)
    }

    #[inline]
    pub(super) fn resolved(&self, slot: u16) -> &RelTypes {
        &self.slots[slot as usize].resolved
    }
}

/// Direction tag for CSR cache keying.
#[inline]
fn dir_key(dir: Direction) -> u8 {
    match dir {
        Direction::Outgoing => 0,
        Direction::Incoming => 1,
        Direction::Both => 2,
    }
}

/// Maximum retained bytes a single [`CsrCache`] can charge before overflowing
/// to per-slice charges (`entries * (size_of::<PeerHop>() + map_entries_bytes(1))`).
#[inline]
pub(super) fn max_csr_cache_retained_bytes() -> u64 {
    (MAX_CSR_CACHE_ENTRIES as u64).saturating_mul(
        (size_of::<PeerHop>() as u64).saturating_add(crate::workspace::map_entries_bytes(1)),
    )
}

/// Owned, detached handle to a sorted adjacency slice.
///
/// Backed by `Rc<[PeerHop]>` so callers can hold slices across recursive levels
/// without borrowing [`CsrCache`]. Overflow slices past [`MAX_CSR_CACHE_ENTRIES`]
/// carry their own [`RetainedTotal`] charge for the lifetime of the handle.
pub(crate) struct LoadedSlice {
    slice: Rc<[PeerHop]>,
    _charge: Option<RetainedTotal>,
}

impl LoadedSlice {
    #[inline]
    pub(crate) fn as_slice(&self) -> &[PeerHop] {
        &self.slice
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.slice.is_empty()
    }
}

/// Per-query lazy sorted CSR cache storing `(peer, rid)` sorted slices.
///
/// Keyed by `(node, dir_tag, type_slot)` where `type_slot` deduplicates
/// identical resolved relationship type filters across the pattern's edges.
pub(crate) struct CsrCache {
    index: IdMap<(NodeId, u8, u16), usize>,
    entries: Vec<Rc<[PeerHop]>>,
    cached_entries: usize,
    charge: RetainedTotal,
    pub(crate) store_reads: u64,
}

impl CsrCache {
    pub(crate) fn new(graph: &ExecGraph<'_>) -> Result<Self> {
        Ok(Self {
            index: IdMap::default(),
            entries: Vec::new(),
            cached_entries: 0,
            charge: graph.retain_bytes(0)?,
            store_reads: 0,
        })
    }

    /// Return a cached slice for `(node, dir, type_slot)` without touching
    /// store locks, or `None` on a cache miss.
    #[inline]
    pub(crate) fn get_cached(
        &self,
        node: NodeId,
        dir: Direction,
        type_slot: u16,
    ) -> Option<LoadedSlice> {
        let key = (node, dir_key(dir), type_slot);
        self.index.get(&key).map(|&idx| LoadedSlice {
            slice: Rc::clone(&self.entries[idx]),
            _charge: None,
        })
    }

    fn finish_load(
        &mut self,
        graph: &ExecGraph<'_>,
        key: (NodeId, u8, u16),
        mut list: Vec<PeerHop>,
    ) -> Result<LoadedSlice> {
        self.store_reads += list.len() as u64;
        list.sort_unstable_by_key(|h| (h.peer, h.rid));

        let slice: Rc<[PeerHop]> = list.into();
        let slice_bytes = slice.len().saturating_mul(size_of::<PeerHop>()) as u64;

        if self.cached_entries < MAX_CSR_CACHE_ENTRIES {
            let bytes = slice_bytes.saturating_add(crate::workspace::map_entries_bytes(1));
            self.charge.add_bytes(graph, bytes)?;
            self.cached_entries = self.cached_entries.saturating_add(slice.len());
            let idx = self.entries.len();
            self.entries.push(Rc::clone(&slice));
            self.index.insert(key, idx);
            Ok(LoadedSlice {
                slice,
                _charge: None,
            })
        } else {
            let charge = graph.retain_bytes(slice_bytes)?;
            Ok(LoadedSlice {
                slice,
                _charge: Some(charge),
            })
        }
    }

    /// Ensure `(node, dir, type_slot)` is loaded and sorted, returning a zero-copy
    /// detached [`LoadedSlice`].
    pub(crate) fn load(
        &mut self,
        graph: &ExecGraph<'_>,
        node: NodeId,
        dir: Direction,
        type_slot: u16,
        types: &RelTypes,
    ) -> Result<LoadedSlice> {
        if let Some(hit) = self.get_cached(node, dir, type_slot) {
            return Ok(hit);
        }

        let key = (node, dir_key(dir), type_slot);
        let mut list = Vec::new();
        graph.try_for_each_hop_resolved(node, dir, types, |rid, peer| {
            list.push(PeerHop { peer, rid });
            Ok::<(), relate_core::Error>(())
        })?;
        self.finish_load(graph, key, list)
    }

    /// Ensure `(node, dir, type_slot)` is loaded and sorted using already-held
    /// per-morsel read guards (valid only when `graph.has_no_pending_writes()`),
    /// eliminating per-miss `RwLock` acquisitions and `Direction::Both`
    /// `UsedSet` heap allocations.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load_with_guards(
        &mut self,
        graph: &ExecGraph<'_>,
        adj: &AdjReadGuards<'_>,
        rels: &RelReadGuard<'_>,
        node: NodeId,
        dir: Direction,
        type_slot: u16,
        types: &RelTypes,
        seen_scratch: &mut UsedSet,
    ) -> Result<LoadedSlice> {
        debug_assert!(graph.has_no_pending_writes());
        if let Some(hit) = self.get_cached(node, dir, type_slot) {
            return Ok(hit);
        }

        let key = (node, dir_key(dir), type_slot);
        let mut list = Vec::new();
        adj.for_each_hop_at(
            rels,
            node,
            dir,
            graph.snapshot_ts(),
            types,
            seen_scratch,
            |rid, peer| {
                list.push(PeerHop { peer, rid });
            },
        );
        self.finish_load(graph, key, list)
    }
}

/// Exponential (galloping) lower bound for `target` in `slice[start..]`,
/// which must be sorted ascending by `PeerHop::peer`.
#[inline]
pub(super) fn gallop_lower_bound(slice: &[PeerHop], start: usize, target: NodeId) -> usize {
    let len = slice.len();
    if start >= len || slice[start].peer >= target {
        return start;
    }
    let mut step = 1usize;
    let mut lo = start;
    while lo + step < len && slice[lo + step].peer < target {
        lo += step;
        step <<= 1;
    }
    let hi = (lo + step + 1).min(len);
    lo + 1 + slice[lo + 1..hi].partition_point(|h| h.peer < target)
}

/// Return the contiguous slice of `PeerHop` entries with `peer == target`,
/// or an empty slice if absent.
#[inline]
pub(crate) fn peer_run(slice: &[PeerHop], target: NodeId) -> &[PeerHop] {
    let start = gallop_lower_bound(slice, 0, target);
    let mut end = start;
    while end < slice.len() && slice[end].peer == target {
        end += 1;
    }
    &slice[start..end]
}

/// Multi-way galloping intersection of `k >= 2` sorted `&[PeerHop]` slices.
///
/// Iterates distinct `peer` runs of the smallest slice and gallops into the
/// remaining `k - 1` slices, invoking `on_match(peer, runs)` with `runs`
/// ordered by the caller's original slice indices `0..k`.
pub(crate) fn intersect_k_slices(
    slices: &[&[PeerHop]],
    mut on_match: impl FnMut(NodeId, &[&[PeerHop]]) -> Result<ControlFlow<()>>,
) -> Result<ControlFlow<()>> {
    let k = slices.len();
    debug_assert!(k >= 2);

    let mut order: Vec<usize> = (0..k).collect();
    order.sort_unstable_by_key(|&i| slices[i].len());

    let s0 = slices[order[0]];
    if s0.is_empty() {
        return Ok(ControlFlow::Continue(()));
    }

    let mut pos = vec![0usize; k];
    let mut runs: Vec<&[PeerHop]> = vec![&[]; k];

    while pos[0] < s0.len() {
        let cand = s0[pos[0]].peer;
        let mut end0 = pos[0] + 1;
        while end0 < s0.len() && s0[end0].peer == cand {
            end0 += 1;
        }
        runs[order[0]] = &s0[pos[0]..end0];
        pos[0] = end0;

        let mut matched = true;
        let mut exhausted = false;
        for oi in 1..k {
            let si = slices[order[oi]];
            let p = gallop_lower_bound(si, pos[oi], cand);
            pos[oi] = p;
            if p >= si.len() {
                matched = false;
                exhausted = true;
                break;
            }
            if si[p].peer != cand {
                matched = false;
                break;
            }
            let mut end_i = p + 1;
            while end_i < si.len() && si[end_i].peer == cand {
                end_i += 1;
            }
            runs[order[oi]] = &si[p..end_i];
            pos[oi] = end_i;
        }

        if matched && on_match(cand, &runs)?.is_break() {
            return Ok(ControlFlow::Break(()));
        }
        if exhausted {
            break;
        }
    }

    Ok(ControlFlow::Continue(()))
}

/// Compute exact valid relationship tuple multiplicity across `runs`,
/// respecting per-edge uniqueness groups (`None` = unconstrained / repeatable
/// or singleton clause; `Some(g)` = distinct `RelId`s within group `g`) and
/// already-used `(group, RelId)` pairs from ancestor levels.
pub(super) fn count_valid_rel_tuples(
    runs: &[&[PeerHop]],
    run_groups: &[Option<u16>],
    used_rels: &[(u16, RelId)],
) -> u128 {
    debug_assert_eq!(runs.len(), run_groups.len());
    if run_groups.iter().all(Option::is_none) {
        return runs
            .iter()
            .fold(1u128, |acc, r| acc.saturating_mul(r.len() as u128));
    }

    let valid_count = |r: &[PeerHop], group: Option<u16>| -> u128 {
        match group {
            None => r.len() as u128,
            Some(g) => r
                .iter()
                .filter(|h| !used_rels.contains(&(g, h.rid)))
                .count() as u128,
        }
    };

    match runs {
        [] => 1,
        [r0] => valid_count(r0, run_groups[0]),
        [r0, r1] => {
            let c0 = valid_count(r0, run_groups[0]);
            if c0 == 0 {
                return 0;
            }
            let c1 = valid_count(r1, run_groups[1]);
            if c1 == 0 {
                return 0;
            }
            if let (Some(g0), Some(g1)) = (run_groups[0], run_groups[1]) {
                if g0 == g1 {
                    let overlap = r0
                        .iter()
                        .filter(|h| {
                            !used_rels.contains(&(g0, h.rid))
                                && r1.binary_search_by_key(&h.rid, |x| x.rid).is_ok()
                        })
                        .count() as u128;
                    return c0.saturating_mul(c1).saturating_sub(overlap);
                }
            }
            c0.saturating_mul(c1)
        }
        _ => {
            let mut picked = Vec::with_capacity(runs.len());
            count_distinct_rec(runs, run_groups, 0, used_rels, &mut picked)
        }
    }
}

fn count_distinct_rec(
    runs: &[&[PeerHop]],
    run_groups: &[Option<u16>],
    idx: usize,
    used_rels: &[(u16, RelId)],
    picked: &mut Vec<(u16, RelId)>,
) -> u128 {
    if idx == runs.len() {
        return 1;
    }
    let Some(g) = run_groups[idx] else {
        let len = runs[idx].len() as u128;
        if len == 0 {
            return 0;
        }
        return len.saturating_mul(count_distinct_rec(
            runs,
            run_groups,
            idx + 1,
            used_rels,
            picked,
        ));
    };
    let mut total = 0u128;
    for h in runs[idx] {
        let key = (g, h.rid);
        if used_rels.contains(&key) || picked.contains(&key) {
            continue;
        }
        picked.push(key);
        total = total.saturating_add(count_distinct_rec(
            runs,
            run_groups,
            idx + 1,
            used_rels,
            picked,
        ));
        picked.pop();
    }
    total
}
