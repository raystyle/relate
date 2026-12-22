//! Tiered, strictly ordered per-label node membership (ADR-0898).
//!
//! Replaces `HashSet<NodeId>` in `Indexes::label_index` so every label bucket
//! yields node ids in ascending or descending `NodeId` order without copying
//! and sorting the whole bucket:
//! - [`LabelSet::Sparse`] holds a `BTreeSet<NodeId>` (~12 B/entry) for small
//!   or sparse labels, keeping label-heavy graphs compact.
//! - [`LabelSet::Dense`] promotes once a label's dense bitmap (`PresenceBits`,
//!   1 bit/slot = `span / 8` bytes) costs no more than the sparse form
//!   (roughly >= 1% density, `len >= 128`), storing negative or sparse outlier
//!   ids in `overflow`. `overflow` and `bits` are kept strictly disjoint: any
//!   `overflow` id absorbed by a bitmap growth is drained into `bits`.

use std::collections::{BTreeSet, HashSet};
use std::ops::Bound;

use relate_core::{NodeId, PresenceBits};

use super::Extremum;

/// Minimum entry count before considering `Sparse -> Dense` promotion.
const PROMOTE_MIN_LEN: usize = 128;

/// Empirical per-entry heap cost of `BTreeSet<i64>` (6-11 keys per ~128 B leaf).
const SPARSE_BYTES_PER_ENTRY: usize = 12;

/// Upper cap on dense bitmap slot indices (268M slots = 32 MiB max bitmap).
const MAX_DENSE_SLOT: usize = 1 << 28;

/// Bounds and direction for an ordered [`LabelSet`] chunk scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LabelIdRange {
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub direction: Extremum,
}

impl LabelIdRange {
    /// Whether `id` lies within `[min, max]`.
    pub(crate) fn contains(self, id: NodeId) -> bool {
        self.min.is_none_or(|lo| id >= lo) && self.max.is_none_or(|hi| id <= hi)
    }
}

/// Maximum growth headroom factor over sparse cost once already in `Dense`.
const DENSE_GROWTH_HEADROOM: usize = 2;

/// Dense bitmap paired with its exact `O(1)` present-bit count.
#[derive(Debug, Clone)]
pub(super) struct DenseBits {
    bits: PresenceBits,
    count: usize,
}

impl DenseBits {
    fn new(len_bits: usize) -> Self {
        Self {
            bits: PresenceBits::new(len_bits),
            count: 0,
        }
    }

    fn slots(&self) -> usize {
        self.bits.len()
    }

    fn end_id(&self) -> i64 {
        i64::try_from(self.slots()).expect("dense slot span fits i64")
    }

    fn slot_of(&self, id: NodeId) -> Option<usize> {
        usize::try_from(id).ok().filter(|&s| s < self.slots())
    }

    fn may_grow_to(slot: usize, population: usize, headroom: usize) -> bool {
        if slot >= MAX_DENSE_SLOT {
            return false;
        }
        let budget = population.saturating_mul(SPARSE_BYTES_PER_ENTRY * headroom);
        dense_bytes_for_max_slot(slot) <= budget
    }

    fn count(&self) -> usize {
        self.count
    }

    #[cfg(test)]
    fn test(&self, slot: usize) -> bool {
        self.bits.test(slot)
    }

    fn insert(&mut self, slot: usize) -> bool {
        if self.bits.set_grow(slot) {
            self.count += 1;
            debug_assert_eq!(self.count, self.bits.count());
            true
        } else {
            false
        }
    }

    fn remove(&mut self, slot: usize) -> bool {
        if self.bits.clear(slot) {
            self.count -= 1;
            debug_assert_eq!(self.count, self.bits.count());
            true
        } else {
            false
        }
    }

    #[cfg(any(test, feature = "research"))]
    fn heap_bytes(&self) -> usize {
        self.bits.heap_bytes()
    }

    fn nth_present(&self, offset: usize, direction: Extremum) -> Option<usize> {
        if offset >= self.count {
            return None;
        }
        self.bits
            .nth_present(offset, matches!(direction, Extremum::Max))
    }

    fn push_present_in_range(
        &self,
        lo: usize,
        hi: usize,
        direction: Extremum,
        target: usize,
        out: &mut Vec<NodeId>,
    ) {
        let limit = target.saturating_sub(out.len());
        if limit == 0 {
            return;
        }
        let mut slots = Vec::with_capacity(limit.min(64));
        self.bits.push_present_in_range(
            lo,
            hi,
            matches!(direction, Extremum::Max),
            limit,
            &mut slots,
        );
        out.extend(
            slots
                .into_iter()
                .map(|s| i64::try_from(s).expect("dense slot index fits i64")),
        );
    }
}

/// Tiered, strictly ordered candidate node set for one interned label.
#[derive(Debug, Clone)]
pub(super) enum LabelSet {
    Sparse(BTreeSet<NodeId>),
    Dense {
        dense: DenseBits,
        overflow: BTreeSet<NodeId>,
    },
}

impl Default for LabelSet {
    fn default() -> Self {
        Self::Sparse(BTreeSet::new())
    }
}

impl LabelSet {
    /// Number of candidate node ids stored in this bucket.
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Sparse(set) => set.len(),
            Self::Dense { dense, overflow } => dense.count() + overflow.len(),
        }
    }

    /// Insert `id`, promoting `Sparse -> Dense` at power-of-two thresholds once
    /// the bitmap is no larger than the sparse `BTreeSet`. Returns `true` if
    /// `id` was not already present.
    pub(super) fn insert(&mut self, id: NodeId) -> bool {
        match self {
            Self::Sparse(set) => {
                if !set.insert(id) {
                    return false;
                }
                let len = set.len();
                if len >= PROMOTE_MIN_LEN && len.is_power_of_two() {
                    self.maybe_promote();
                }
                true
            }
            Self::Dense { dense, overflow } => {
                if let Some(slot) = dense.slot_of(id) {
                    return dense.insert(slot);
                }
                if let Ok(slot) = usize::try_from(id) {
                    let population = dense.count() + overflow.len() + 1;
                    if DenseBits::may_grow_to(slot, population, DENSE_GROWTH_HEADROOM) {
                        let old_slots = dense.slots();
                        let inserted = dense.insert(slot);
                        if dense.slots() > old_slots && !overflow.is_empty() {
                            absorb_overflow_into_dense(dense, overflow, old_slots);
                        }
                        return inserted;
                    }
                }
                overflow.insert(id)
            }
        }
    }

    /// Remove `id` from the bucket, returning `true` if it was present.
    pub(super) fn remove(&mut self, id: &NodeId) -> bool {
        match self {
            Self::Sparse(set) => set.remove(id),
            Self::Dense { dense, overflow } => match dense.slot_of(*id) {
                Some(slot) => dense.remove(slot),
                None => overflow.remove(id),
            },
        }
    }

    /// Whether `id` is currently recorded in this bucket.
    #[cfg(test)]
    pub(super) fn contains(&self, id: &NodeId) -> bool {
        match self {
            Self::Sparse(set) => set.contains(id),
            Self::Dense { dense, overflow } => match dense.slot_of(*id) {
                Some(slot) => dense.test(slot),
                None => overflow.contains(id),
            },
        }
    }

    /// Estimated heap bytes held by this label bucket (for `Graph::census`).
    #[cfg(any(test, feature = "research"))]
    pub(super) fn heap_bytes(&self) -> u64 {
        match self {
            Self::Sparse(set) => (set.len() * SPARSE_BYTES_PER_ENTRY) as u64,
            Self::Dense { dense, overflow } => {
                (dense.heap_bytes() + overflow.len() * SPARSE_BYTES_PER_ENTRY) as u64
            }
        }
    }

    /// Copy at most `cap` ids in ascending order, returning `(ids, whole)`.
    pub(super) fn copy_capped(&self, cap: usize) -> (Vec<NodeId>, bool) {
        let total = self.len();
        let whole = total <= cap;
        let take = total.min(cap);
        let mut out = Vec::with_capacity(take);
        if take > 0 {
            let mut cursor = None;
            let range = LabelIdRange {
                min: None,
                max: None,
                direction: Extremum::Min,
            };
            self.fill_chunk_in_bounds(&mut cursor, range, take, &mut out);
        }
        (out, whole)
    }

    /// Materialize all ids in strictly ascending order.
    pub(super) fn to_sorted_vec(&self) -> Vec<NodeId> {
        self.copy_capped(usize::MAX).0
    }

    /// Materialize all ids as an unordered `HashSet` (used by legacy
    /// membership-memo callers).
    pub(super) fn to_hash_set(&self) -> HashSet<NodeId> {
        let mut out = HashSet::with_capacity(self.len());
        match self {
            Self::Sparse(set) => out.extend(set.iter().copied()),
            Self::Dense { .. } => out.extend(self.to_sorted_vec()),
        }
        out
    }

    /// The `offset`-th id in strictly ascending (`Extremum::Min`) or
    /// descending (`Extremum::Max`) order, or `None` if `offset >= self.len()`.
    /// Uses hardware `u64::count_ones()` per word on the dense bitmap.
    pub(super) fn nth_id(&self, offset: usize, direction: Extremum) -> Option<NodeId> {
        let total = self.len();
        if offset >= total {
            return None;
        }
        match self {
            Self::Sparse(set) => match direction {
                Extremum::Max => set.iter().rev().nth(offset).copied(),
                Extremum::Min => set.iter().nth(offset).copied(),
            },
            Self::Dense { dense, overflow } => {
                let dense_end = dense.end_id();
                let neg_count = overflow.range(..0).count();
                let dense_count = dense.count();
                let high_count = overflow.len() - neg_count;
                match direction {
                    Extremum::Min => {
                        if offset < neg_count {
                            overflow.range(..0).nth(offset).copied()
                        } else if offset < neg_count + dense_count {
                            dense
                                .nth_present(offset - neg_count, Extremum::Min)
                                .map(|s| i64::try_from(s).expect("dense node id fits i64"))
                        } else {
                            overflow
                                .range(dense_end..)
                                .nth(offset - neg_count - dense_count)
                                .copied()
                        }
                    }
                    Extremum::Max => {
                        if offset < high_count {
                            overflow.range(dense_end..).rev().nth(offset).copied()
                        } else if offset < high_count + dense_count {
                            dense
                                .nth_present(offset - high_count, Extremum::Max)
                                .map(|s| i64::try_from(s).expect("dense node id fits i64"))
                        } else {
                            overflow
                                .range(..0)
                                .rev()
                                .nth(offset - high_count - dense_count)
                                .copied()
                        }
                    }
                }
            }
        }
    }

    /// Append up to `chunk_size` ids within `[range.min, range.max]` strictly
    /// past `*cursor` in `range.direction` order into `out`, advancing `*cursor`
    /// to the last emitted id.
    pub(super) fn fill_chunk_in_bounds(
        &self,
        cursor: &mut Option<NodeId>,
        range: LabelIdRange,
        chunk_size: usize,
        out: &mut Vec<NodeId>,
    ) {
        if chunk_size == 0 {
            return;
        }
        let Some(lo) = walk_bound(*cursor, range.min, range.direction, true) else {
            return;
        };
        let Some(hi) = walk_bound(*cursor, range.max, range.direction, false) else {
            return;
        };
        if bounds_empty(lo, hi) {
            return;
        }

        let start_len = out.len();
        let target = start_len + chunk_size;

        match self {
            Self::Sparse(set) => {
                push_until(set.range((lo, hi)).copied(), range.direction, target, out);
            }
            Self::Dense { dense, overflow } => {
                let dense_end = dense.end_id();
                let dense_lo = clamp_lo_to_usize(lo);
                let dense_hi = clamp_hi_to_usize(hi, dense.slots());
                match range.direction {
                    Extremum::Min => {
                        if !overflow.is_empty() && out.len() < target {
                            let neg_hi = intersect_hi(hi, Bound::Excluded(0));
                            if !bounds_empty(lo, neg_hi) {
                                push_until(
                                    overflow.range((lo, neg_hi)).copied(),
                                    Extremum::Min,
                                    target,
                                    out,
                                );
                            }
                        }
                        if out.len() < target {
                            if let (Some(dlo), Some(dhi)) = (dense_lo, dense_hi) {
                                dense.push_present_in_range(dlo, dhi, Extremum::Min, target, out);
                            }
                        }
                        if !overflow.is_empty() && out.len() < target {
                            let high_lo = intersect_lo(lo, Bound::Included(dense_end));
                            if !bounds_empty(high_lo, hi) {
                                push_until(
                                    overflow.range((high_lo, hi)).copied(),
                                    Extremum::Min,
                                    target,
                                    out,
                                );
                            }
                        }
                    }
                    Extremum::Max => {
                        if !overflow.is_empty() && out.len() < target {
                            let high_lo = intersect_lo(lo, Bound::Included(dense_end));
                            if !bounds_empty(high_lo, hi) {
                                push_until(
                                    overflow.range((high_lo, hi)).copied(),
                                    Extremum::Max,
                                    target,
                                    out,
                                );
                            }
                        }
                        if out.len() < target {
                            if let (Some(dlo), Some(dhi)) = (dense_lo, dense_hi) {
                                dense.push_present_in_range(dlo, dhi, Extremum::Max, target, out);
                            }
                        }
                        if !overflow.is_empty() && out.len() < target {
                            let neg_hi = intersect_hi(hi, Bound::Excluded(0));
                            if !bounds_empty(lo, neg_hi) {
                                push_until(
                                    overflow.range((lo, neg_hi)).copied(),
                                    Extremum::Max,
                                    target,
                                    out,
                                );
                            }
                        }
                    }
                }
            }
        }

        if out.len() > start_len {
            *cursor = out.last().copied();
        }
    }

    fn maybe_promote(&mut self) {
        let Self::Sparse(set) = self else { return };
        let non_neg_max = set
            .range(0..)
            .next_back()
            .copied()
            .and_then(|v| usize::try_from(v).ok());
        let Some(max_slot) = non_neg_max else {
            return;
        };
        if !DenseBits::may_grow_to(max_slot, set.len(), 1) {
            return;
        }
        let mut dense = DenseBits::new(max_slot + 1);
        let mut overflow = BTreeSet::new();
        for &id in set.iter() {
            if let Ok(slot) = usize::try_from(id) {
                if slot <= max_slot {
                    dense.insert(slot);
                    continue;
                }
            }
            overflow.insert(id);
        }
        *self = Self::Dense { dense, overflow };
    }
}

/// Drain any non-negative `overflow` ids that now fall within `old_len..dense.len()`
/// into `dense`, preserving the strict disjointness invariant between `dense`
/// and `overflow`.
fn absorb_overflow_into_dense(
    dense: &mut DenseBits,
    overflow: &mut BTreeSet<NodeId>,
    old_slots: usize,
) {
    let lo = i64::try_from(old_slots).expect("dense slot span fits i64");
    let hi = dense.end_id();
    if lo >= hi {
        return;
    }
    let absorbed: Vec<NodeId> = overflow.range(lo..hi).copied().collect();
    for id in absorbed {
        overflow.remove(&id);
        let slot = usize::try_from(id).expect("absorbed overflow id is non-negative");
        dense.insert(slot);
    }
}

fn dense_bytes_for_max_slot(max_slot: usize) -> usize {
    (max_slot + 1).div_ceil(64) * std::mem::size_of::<u64>()
}

/// Effective inclusive/unbounded lower (`is_lo = true`) or upper (`is_lo = false`)
/// bound combining `limit` with the strict post-`cursor` step in `direction`.
/// Returns `None` when advancing past `cursor` overflows `i64`.
fn walk_bound(
    cursor: Option<NodeId>,
    limit: Option<i64>,
    direction: Extremum,
    is_lo: bool,
) -> Option<Bound<i64>> {
    let apply_cursor = (is_lo && matches!(direction, Extremum::Min))
        || (!is_lo && matches!(direction, Extremum::Max));
    let stepped = if apply_cursor {
        match cursor {
            Some(c) => Some(if is_lo {
                c.checked_add(1)?
            } else {
                c.checked_sub(1)?
            }),
            None => None,
        }
    } else {
        None
    };
    let merged = match (limit, stepped) {
        (Some(a), Some(b)) => Some(if is_lo { a.max(b) } else { a.min(b) }),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    };
    Some(merged.map_or(Bound::Unbounded, Bound::Included))
}

fn push_until(
    iter: impl DoubleEndedIterator<Item = NodeId>,
    direction: Extremum,
    target: usize,
    out: &mut Vec<NodeId>,
) {
    let need = target.saturating_sub(out.len());
    if need == 0 {
        return;
    }
    match direction {
        Extremum::Min => out.extend(iter.take(need)),
        Extremum::Max => out.extend(iter.rev().take(need)),
    }
}

fn bounds_empty(lo: Bound<i64>, hi: Bound<i64>) -> bool {
    match (lo, hi) {
        (Bound::Included(a), Bound::Included(b)) => a > b,
        (Bound::Included(a), Bound::Excluded(b))
        | (Bound::Excluded(a), Bound::Included(b))
        | (Bound::Excluded(a), Bound::Excluded(b)) => a >= b,
        _ => false,
    }
}

fn intersect_lo(a: Bound<i64>, b: Bound<i64>) -> Bound<i64> {
    match (a, b) {
        (Bound::Unbounded, x) | (x, Bound::Unbounded) => x,
        (Bound::Included(x), Bound::Included(y)) => Bound::Included(x.max(y)),
        (Bound::Excluded(x), Bound::Excluded(y)) => Bound::Excluded(x.max(y)),
        (Bound::Included(x), Bound::Excluded(y)) | (Bound::Excluded(y), Bound::Included(x)) => {
            if x > y {
                Bound::Included(x)
            } else {
                Bound::Excluded(y)
            }
        }
    }
}

fn intersect_hi(a: Bound<i64>, b: Bound<i64>) -> Bound<i64> {
    match (a, b) {
        (Bound::Unbounded, x) | (x, Bound::Unbounded) => x,
        (Bound::Included(x), Bound::Included(y)) => Bound::Included(x.min(y)),
        (Bound::Excluded(x), Bound::Excluded(y)) => Bound::Excluded(x.min(y)),
        (Bound::Included(x), Bound::Excluded(y)) | (Bound::Excluded(y), Bound::Included(x)) => {
            if x < y {
                Bound::Included(x)
            } else {
                Bound::Excluded(y)
            }
        }
    }
}

fn clamp_lo_to_usize(lo: Bound<i64>) -> Option<usize> {
    match lo {
        Bound::Unbounded => Some(0),
        Bound::Included(v) => Some(if v <= 0 { 0 } else { usize::try_from(v).ok()? }),
        Bound::Excluded(v) => {
            let next = v.checked_add(1)?;
            Some(if next <= 0 {
                0
            } else {
                usize::try_from(next).ok()?
            })
        }
    }
}

fn clamp_hi_to_usize(hi: Bound<i64>, dense_len: usize) -> Option<usize> {
    if dense_len == 0 {
        return None;
    }
    let max_slot = dense_len - 1;
    match hi {
        Bound::Unbounded => Some(max_slot),
        Bound::Included(v) => {
            if v < 0 {
                None
            } else {
                Some(usize::try_from(v).map_or(max_slot, |u| u.min(max_slot)))
            }
        }
        Bound::Excluded(v) => {
            if v <= 0 {
                None
            } else {
                let prev = v - 1;
                Some(usize::try_from(prev).map_or(max_slot, |u| u.min(max_slot)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_promotes_to_dense_and_keeps_exact_order_and_nth() {
        let mut set = LabelSet::default();
        // Insert 300 even ids in 0..600 -> density 50%, promotes at 128.
        for i in (0..600i64).step_by(2) {
            assert!(set.insert(i));
            assert!(!set.insert(i));
        }
        assert!(matches!(set, LabelSet::Dense { .. }));
        assert_eq!(set.len(), 300);
        // Outlier negative and high id route to overflow without blowing up bitmap.
        assert!(set.insert(-5));
        assert!(set.insert(50_000_000));
        assert_eq!(set.len(), 302);
        assert!(set.heap_bytes() < 1024);

        let all = set.to_sorted_vec();
        assert_eq!(all.len(), 302);
        assert!(all.windows(2).all(|w| w[0] < w[1]));

        // Verify ascending & descending chunked reads match `all`.
        let asc_range = LabelIdRange {
            min: None,
            max: None,
            direction: Extremum::Min,
        };
        let mut cursor = None;
        let mut asc = Vec::new();
        loop {
            let before = asc.len();
            set.fill_chunk_in_bounds(&mut cursor, asc_range, 17, &mut asc);
            if asc.len() == before {
                break;
            }
        }
        assert_eq!(asc, all);

        let desc_range = LabelIdRange {
            min: None,
            max: None,
            direction: Extremum::Max,
        };
        let mut cursor = None;
        let mut desc = Vec::new();
        loop {
            let before = desc.len();
            set.fill_chunk_in_bounds(&mut cursor, desc_range, 17, &mut desc);
            if desc.len() == before {
                break;
            }
        }
        let mut rev_all = all.clone();
        rev_all.reverse();
        assert_eq!(desc, rev_all);

        // Verify range bounds [100, 140].
        let mut cursor = None;
        let mut bounded = Vec::new();
        set.fill_chunk_in_bounds(
            &mut cursor,
            LabelIdRange {
                min: Some(100),
                max: Some(140),
                direction: Extremum::Min,
            },
            64,
            &mut bounded,
        );
        assert_eq!(bounded, (100..=140i64).step_by(2).collect::<Vec<_>>());

        // Verify nth_id ascending and descending for every position.
        for (idx, &expected) in all.iter().enumerate() {
            assert_eq!(set.nth_id(idx, Extremum::Min), Some(expected));
        }
        for (idx, &expected) in rev_all.iter().enumerate() {
            assert_eq!(set.nth_id(idx, Extremum::Max), Some(expected));
        }
        assert_eq!(set.nth_id(all.len(), Extremum::Min), None);

        // Remove dense and overflow entries.
        assert!(set.remove(&100));
        assert!(!set.contains(&100));
        assert!(set.remove(&-5));
        assert!(set.remove(&50_000_000));
        assert_eq!(set.len(), 299);
    }

    #[test]
    fn dense_growth_absorbs_overflow_without_duplicating_membership() {
        let mut set = LabelSet::default();
        for i in 0..128i64 {
            assert!(set.insert(i));
        }
        assert!(matches!(set, LabelSet::Dense { .. }));
        // Insert an outlier that initially lands in `overflow` (slot 40_000 > budget).
        let outlier = 40_000i64;
        assert!(set.insert(outlier));
        assert_eq!(set.len(), 129);
        // Now grow the dense population so the bitmap expands past `outlier`.
        for i in 128..500i64 {
            assert!(set.insert(i));
        }
        assert!(set.insert(45_000));
        // Re-inserting `outlier` must report already-present and never duplicate.
        assert!(!set.insert(outlier));
        assert_eq!(set.len(), 502);
        let sorted = set.to_sorted_vec();
        assert_eq!(sorted.len(), 502);
        assert!(sorted.windows(2).all(|w| w[0] < w[1]));
        // Removing `outlier` once must remove it completely.
        assert!(set.remove(&outlier));
        assert!(!set.contains(&outlier));
        assert_eq!(set.len(), 501);
    }

    #[test]
    fn label_heavy_sparse_graph_stays_sparse_and_compact() {
        // 1,000 labels x 20 nodes each over a 300k-node id space.
        let mut total_bytes = 0u64;
        for l in 0..1_000i64 {
            let mut set = LabelSet::default();
            for j in 0..20i64 {
                set.insert(l * 300 + j * 10);
            }
            assert!(matches!(set, LabelSet::Sparse(_)));
            total_bytes += set.heap_bytes();
        }
        // Pure PresenceBits would be ~37.5 MiB; tiered LabelSet is ~240 KiB.
        assert!(total_bytes <= 300 * 1024, "total_bytes={total_bytes}");
    }
}
