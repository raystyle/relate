//! The value → ids table behind a lazy equality pair (ADR-0063, ADR-0185,
//! ADR-0614): one compact bucket per distinct property value.
//!
//! Most buckets hold exactly one id (an `id`-style property), a few hold
//! very many (a status or a year). The table is shaped for both:
//!
//! * a bucket is one [`Slot`] word — the id itself when it is alone, or
//!   the index of a sorted `Vec<NodeId>` in the table's [`Slab`] when two
//!   or more ids share the value (membership by binary search, ascending
//!   iteration, no per-bucket hash table, and a unique key pays no `Vec`
//!   header);
//! * the dominant key — an integer, which `Float(1.0)` shares by the
//!   equivalence rule — keys an `i64` table instead of the general
//!   [`GroupKey`] tree, so an integer bucket costs a word of key and a
//!   word of slot, not the key's full footprint;
//! * an emptied bucket leaves the table, so a value no id carries any more
//!   costs nothing;
//! * a build that sees a nearly unique key presizes its table once
//!   ([`PairPostings::presize`]), so it never holds a table and its
//!   doubled successor at the same time.
//!
//! Both tables use the seeded hash policy: a property value is a key a
//! client can steer, and ADR-0355 bars the keyless id hasher from those.
//! Node ids ride no hash table here at all.

use super::*;
use crate::group_key::GroupKey;
use crate::hash_seed::{seeded_map, SeededMap};
use std::hash::Hash;

/// Candidates a build posts before it decides whether the key looks
/// unique and presizes ([`PairPostings::presize`]).
pub(super) const PRESIZE_PREFIX: usize = 1024;

/// A prefix looks like a unique key when its buckets are at least this
/// percentage of its posted ids: a few repeats (a near-key with stray
/// duplicates) still presize, a low-cardinality key never does.
const PRESIZE_UNIQUE_PERCENT: usize = 90;

/// The statistics' distinct estimate is about 3% off; reserving it plus
/// `1 / PRESIZE_MARGIN_DIVISOR` (5%) covers that error.
const PRESIZE_MARGIN_DIVISOR: usize = 20;

/// A `Many` list shrinks after a removal once its capacity exceeds
/// `SHRINK_FACTOR * len + SHRINK_SLACK`: the slack keeps a small list from
/// reallocating on every removal, the factor bounds the waste of a large
/// one at a constant multiple.
const SHRINK_FACTOR: usize = 2;
const SHRINK_SLACK: usize = 8;

/// One bucket's word. A non-negative value is the bucket's only id; a
/// negative value is `!i`, the index `i` of the bucket's ids in the
/// table's [`Slab`] (two or more ids, ascending). A persisted node id is
/// non-negative (`validate_persisted_id`) and a virtual, negative id has
/// no store entry and is never posted, so the sign is free to carry the
/// form.
#[derive(Clone, Copy, Debug)]
struct Slot(NodeId);

/// The two forms a [`Slot`] decodes to — the one place the sign is read.
enum SlotKind {
    One(NodeId),
    Many(usize),
}

impl Slot {
    fn one(id: NodeId) -> Self {
        relate_core::invariant!(
            id >= 0,
            "a posted node id is a persisted, non-negative id, got {id}"
        );
        Slot(id)
    }

    fn many(index: usize) -> Self {
        debug_assert!(
            NodeId::try_from(index).is_ok(),
            "a slab index fits a node id"
        );
        Slot(!(index as NodeId))
    }

    fn kind(self) -> SlotKind {
        if self.0 >= 0 {
            SlotKind::One(self.0)
        } else {
            SlotKind::Many((!self.0) as usize)
        }
    }

    /// The bucket's ids ascending. A lone id is borrowed from the slot
    /// itself.
    fn ids<'a>(&'a self, slab: &'a Slab) -> &'a [NodeId] {
        match self.kind() {
            SlotKind::One(_) => std::slice::from_ref(&self.0),
            SlotKind::Many(index) => slab.list(index),
        }
    }

    /// Add `id` to the bucket: a second distinct id promotes a lone slot to
    /// a slab list, a present id changes nothing.
    fn insert(&mut self, id: NodeId, slab: &mut Slab) {
        match self.kind() {
            SlotKind::One(held) if held == id => {}
            SlotKind::One(held) => {
                let pair = if held < id { [held, id] } else { [id, held] };
                *self = slab.alloc(pair.to_vec());
            }
            SlotKind::Many(index) => slab.insert_sorted(index, id),
        }
    }

    /// Remove `id` from the bucket: a list that shrinks to one id demotes
    /// the slot to that id inline. Returns `true` when the bucket is now
    /// empty (the caller drops it); an absent id changes nothing.
    fn remove(&mut self, id: NodeId, slab: &mut Slab) -> bool {
        match self.kind() {
            SlotKind::One(held) if held == id => true,
            SlotKind::One(_) => false,
            SlotKind::Many(index) => {
                if let Some(only) = slab.remove_sorted(index, id) {
                    *self = Slot::one(only);
                }
                false
            }
        }
    }
}

/// The id lists of every `Many` bucket of one table. A list whose bucket
/// demotes to one id gives its index back for the next bucket to reuse.
#[derive(Debug, Default)]
struct Slab {
    lists: Vec<Vec<NodeId>>,
    free: Vec<usize>,
}

impl Slab {
    fn alloc(&mut self, ids: Vec<NodeId>) -> Slot {
        let index = self.free.pop().unwrap_or_else(|| {
            self.lists.push(Vec::new());
            self.lists.len() - 1
        });
        self.lists[index] = ids;
        Slot::many(index)
    }

    fn list(&self, index: usize) -> &[NodeId] {
        &self.lists[index]
    }

    fn insert_sorted(&mut self, index: usize, id: NodeId) {
        let ids = &mut self.lists[index];
        if let Err(at) = ids.binary_search(&id) {
            ids.insert(at, id);
        }
    }

    /// Remove `id` from list `index`. When one id survives, the list is
    /// released for reuse and that id is returned for the bucket to hold
    /// inline.
    fn remove_sorted(&mut self, index: usize, id: NodeId) -> Option<NodeId> {
        let ids = &mut self.lists[index];
        let at = ids.binary_search(&id).ok()?;
        ids.remove(at);
        if let [only] = ids.as_slice() {
            let only = *only;
            self.lists[index] = Vec::new();
            self.free.push(index);
            Some(only)
        } else {
            if ids.capacity() > SHRINK_FACTOR * ids.len() + SHRINK_SLACK {
                ids.shrink_to_fit();
            }
            None
        }
    }

    fn shrink_to_fit(&mut self) {
        self.lists.iter_mut().for_each(Vec::shrink_to_fit);
        self.lists.shrink_to_fit();
        self.free.shrink_to_fit();
    }
}

/// One key class's table: the bucket protocol written once, for either key
/// type.
#[derive(Debug)]
struct Table<K> {
    map: SeededMap<K, Slot>,
    slab: Slab,
}

impl<K> Default for Table<K> {
    fn default() -> Self {
        Self {
            map: seeded_map(),
            slab: Slab::default(),
        }
    }
}

impl<K: Eq + Hash> Table<K> {
    /// Reserve room for `additional` more buckets.
    fn reserve(&mut self, additional: usize) {
        self.map.reserve(additional);
    }

    fn post(&mut self, key: K, id: NodeId) {
        assert!(
            id >= 0,
            "a posted node id is a persisted, non-negative id, got {id}"
        );
        let slot = self.map.entry(key).or_insert_with(|| Slot::one(id));
        slot.insert(id, &mut self.slab);
    }

    /// Remove `id` from `key`'s bucket. The bucket demotes to one inline
    /// id when it shrinks to a singleton and leaves the table when it
    /// empties; an absent id changes nothing.
    fn unpost(&mut self, key: &K, id: NodeId) {
        let Some(slot) = self.map.get_mut(key) else {
            return;
        };
        if slot.remove(id, &mut self.slab) {
            self.map.remove(key);
        }
    }

    fn get(&self, key: &K) -> Option<&[NodeId]> {
        self.map.get(key).map(|slot| slot.ids(&self.slab))
    }

    /// Release the capacity a build's appends left behind: every list to
    /// its length, the slab and the table to their entry counts.
    fn shrink_to_fit(&mut self) {
        self.slab.shrink_to_fit();
        self.map.shrink_to_fit();
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    /// The ids held across every bucket.
    fn posted(&self) -> usize {
        self.map
            .values()
            .map(|slot| slot.ids(&self.slab).len())
            .sum()
    }

    fn keys(&self) -> impl Iterator<Item = &K> {
        self.map.keys()
    }
}

/// Property value → ids for one lazy pair. Integer-equivalent values key
/// the `i64` table; every other value keys the general one.
#[derive(Debug, Default)]
pub(super) struct PairPostings {
    ints: Table<i64>,
    others: Table<GroupKey>,
}

impl PairPostings {
    /// Post `id` under `gk`. A bulk build posts ids ascending, which keeps
    /// every `Many` bucket an append.
    pub(super) fn post(&mut self, gk: &GroupKey, id: NodeId) {
        match gk.as_int() {
            Some(i) => self.ints.post(i, id),
            None => self.others.post(gk.clone(), id),
        }
    }

    /// Remove `id` from `gk`'s bucket, dropping the bucket when it empties.
    pub(super) fn unpost(&mut self, gk: &GroupKey, id: NodeId) {
        match gk.as_int() {
            Some(i) => self.ints.unpost(&i, id),
            None => self.others.unpost(gk, id),
        }
    }

    /// The bucket's ids ascending, or `None` when no id carries `gk`.
    pub(super) fn bucket(&self, gk: &GroupKey) -> Option<&[NodeId]> {
        match gk.as_int() {
            Some(i) => self.ints.get(&i),
            None => self.others.get(gk),
        }
    }

    /// Reserve in the table that took most keys, the one choice rule both
    /// presize paths share: `additional` is told that table's bucket count
    /// and answers how many more buckets to make room for.
    fn reserve_in_busiest(&mut self, additional: impl FnOnce(usize) -> usize) {
        if self.ints.len() >= self.others.len() {
            let more = additional(self.ints.len());
            self.ints.reserve(more);
        } else {
            let more = additional(self.others.len());
            self.others.reserve(more);
        }
    }

    /// Size the table once, after the build's first `prefix` candidates, so
    /// it never doubles beside its predecessor (peak at steady state).
    ///
    /// With a `distinct` count published for the key (the key statistics'
    /// distinct estimate, about 3% off) the statistics decide: the busiest
    /// table reserves `distinct` plus a 5% margin, capped at `total`, minus
    /// the buckets it already holds. The sample is not consulted, so a prefix
    /// that is not representative (sorted or clustered ids) no longer
    /// misleads the build. A key with few distinct values reserves next to
    /// nothing, so a million-node label with five values never sizes a
    /// table for a million.
    ///
    /// Without statistics the prefix is the evidence: when its buckets are
    /// nearly as many as its posted ids the key looks unique, and the table
    /// reserves the buckets the remaining `total - prefix` candidates will
    /// add at the prefix's rate; otherwise it reserves nothing.
    pub(super) fn presize(&mut self, prefix: usize, total: usize, distinct: Option<u64>) {
        if prefix == 0 || total <= prefix {
            return;
        }
        let Some(estimate) = self.final_distinct_estimate(prefix, total, distinct) else {
            return;
        };
        self.reserve_in_busiest(|held| estimate.saturating_sub(held));
    }

    /// The one estimate of the build's final distinct count `presize` sizes
    /// from, capped at `total`: the published `distinct` plus its margin
    /// when there is one, otherwise the prefix's bucket count scaled to
    /// `total` when the prefix looks unique, otherwise `None` (nothing to
    /// reserve). The published count saturates in `u64` first: a count above
    /// `total` is capped by `total` anyway.
    fn final_distinct_estimate(
        &self,
        prefix: usize,
        total: usize,
        distinct: Option<u64>,
    ) -> Option<usize> {
        if let Some(distinct) = distinct {
            let capped = distinct.min(total as u64);
            let want = capped.saturating_add(capped / PRESIZE_MARGIN_DIVISOR as u64);
            return Some(want.min(total as u64) as usize);
        }
        let buckets = self.ints.len() + self.others.len();
        let ids = self.ints.posted() + self.others.posted();
        if buckets == 0 || buckets * 100 < ids * PRESIZE_UNIQUE_PERCENT {
            return None;
        }
        Some((buckets.saturating_mul(total) / prefix).min(total))
    }

    /// The two tables' bucket capacities, `(integer, general)`: what a
    /// build's growth (or its absence) leaves visible to a test.
    #[cfg(test)]
    pub(super) fn capacities(&self) -> (usize, usize) {
        (self.ints.map.capacity(), self.others.map.capacity())
    }

    /// Release the capacity a build's appends left behind: every `Many`
    /// list to its length, both tables to their entry count.
    pub(super) fn shrink_to_fit(&mut self) {
        self.ints.shrink_to_fit();
        self.others.shrink_to_fit();
    }

    /// The bucket's ids ascending; empty when no id carries `gk`.
    pub(super) fn ids(&self, gk: &GroupKey) -> &[NodeId] {
        self.bucket(gk).unwrap_or(&[])
    }

    /// Every posted value's key in the canonical [`GroupKey`] order — the
    /// order any deterministic walk of group keys states.
    pub(super) fn keys_sorted(&self) -> Vec<GroupKey> {
        let mut keys: Vec<GroupKey> = self
            .ints
            .keys()
            .map(|i| GroupKey::from_int(*i))
            .chain(self.others.keys().cloned())
            .collect();
        keys.sort();
        keys
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.ints.len() + self.others.len()
    }
}

#[cfg(test)]
mod tests;
