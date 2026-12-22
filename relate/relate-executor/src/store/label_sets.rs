//! Interned node label sets (ADR-0900 decisions 7-9): each distinct sorted
//! `LabelId` list is hash-consed once into a dense [`LabelSetId`], set 0 the
//! empty set.
//!
//! Reads of id→set are lock-free on the segmented scheme both store tables
//! share ([`super::segmented`], the token dictionaries' and this table's
//! geometry): segments are allocated once and never move, so a published
//! entry is a plain index with no `Arc` clone.
//! set→id keeps a `DashMap` on the keyless id policy — the keys are
//! engine-assigned label ids a client cannot choose, so FxHash applies and
//! SipHash buys no attack resistance a client could exercise (ADR-0355) —
//! that only the intern path and the `SET`/`REMOVE` transitions touch.
//!
//! The table holds ids only. The label strings a surface needs are built
//! lazily, once per set, on the first hand-out that asks (ADR-0900 decision
//! 9): a store whose results never return a node never builds one.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use relate_names::{LabelId, LabelSetId};

use crate::hash_seed::FxBuildHasher;

use super::segmented::{locate, segment_len, SEGMENTS};

type Segment = Box<[OnceLock<Arc<SetEntry>>]>;

/// One interned set: its sorted label ids and, built on first hand-out, the
/// shared label strings in the same order.
#[derive(Debug)]
struct SetEntry {
    ids: Box<[LabelId]>,
    strings: OnceLock<Arc<Vec<String>>>,
}

/// The label-set table. Append-only for the process lifetime; the empty set
/// is id 0.
pub(crate) struct LabelSets {
    /// set→id, keyed by the sorted ids (id policy: engine-assigned, ADR-0355).
    to_id: DashMap<Box<[LabelId]>, LabelSetId, FxBuildHasher>,
    /// Lock-free id→entry: `segments[k]` is allocated on first use and never
    /// reallocated, and each slot is written once.
    segments: [OnceLock<Segment>; SEGMENTS],
    next_id: AtomicU32,
    /// Retained bytes: distinct set entries and their built strings.
    bytes: AtomicU64,
}

impl std::fmt::Debug for LabelSets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LabelSets")
            .field("len", &self.len())
            .field("bytes", &self.bytes())
            .finish()
    }
}

impl Default for LabelSets {
    fn default() -> Self {
        let sets = Self {
            to_id: DashMap::default(),
            segments: std::array::from_fn(|_| OnceLock::new()),
            next_id: AtomicU32::new(0),
            bytes: AtomicU64::new(0),
        };
        let empty = sets.intern(&[]);
        debug_assert_eq!(empty.raw(), 0, "the empty label set is id 0");
        sets
    }
}

impl LabelSets {
    pub(crate) fn len(&self) -> usize {
        self.next_id.load(Ordering::Acquire) as usize
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// The set id of `ids`, minting it on first sight. The table owns the
    /// canonical spelling: an unsorted or duplicate-bearing list is
    /// normalized here, so every caller of the same label multiset gets the
    /// same id whatever order it handed over.
    pub(crate) fn intern(&self, ids: &[LabelId]) -> LabelSetId {
        if ids.windows(2).all(|w| w[0] < w[1]) {
            return self.intern_canonical(ids);
        }
        let mut canonical = ids.to_vec();
        canonical.sort_unstable();
        canonical.dedup();
        self.intern_canonical(&canonical)
    }

    /// [`LabelSets::intern`] for an already sorted, deduplicated list.
    fn intern_canonical(&self, ids: &[LabelId]) -> LabelSetId {
        // Borrowed-slice lookup: the hit path allocates nothing.
        if let Some(id) = self.to_id.get(ids) {
            return *id;
        }
        // `entry` holds the shard write lock, so a concurrent `intern` of the
        // same set takes the occupied arm and both callers get one id.
        match self.to_id.entry(ids.to_vec().into_boxed_slice()) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let id = LabelSetId::from_raw(self.next_id.fetch_add(1, Ordering::AcqRel));
                let set = Arc::new(SetEntry {
                    ids: entry.key().clone(),
                    strings: OnceLock::new(),
                });
                // Publish id→entry before the id is reachable via `to_id`, so
                // an `ids(set)` that sees the id always finds the entry.
                let (seg, off) = locate(id.raw());
                let segment = self.segments[seg]
                    .get_or_init(|| (0..segment_len(seg)).map(|_| OnceLock::new()).collect());
                segment[off]
                    .set(set)
                    .expect("a label-set slot is written once");
                entry.insert(id);
                self.bytes.fetch_add(
                    crate::memory::label_set_table_bytes(ids.len()),
                    Ordering::Relaxed,
                );
                id
            }
        }
    }

    /// The id of an already interned set, without minting one — the redo
    /// estimate's pure read: it must see what the table holds, never grow it.
    pub(crate) fn get(&self, ids: &[LabelId]) -> Option<LabelSetId> {
        debug_assert!(
            ids.windows(2).all(|w| w[0] < w[1]),
            "a label-set lookup is sorted and deduplicated by the caller"
        );
        self.to_id.get(ids).map(|id| *id)
    }

    /// The sorted label ids of `set`. Every reachable id was published by
    /// [`LabelSets::intern`] before use, so a miss is a bug, not data.
    pub(crate) fn ids(&self, set: LabelSetId) -> &[LabelId] {
        &self.entry(set).ids
    }

    /// The label strings of `set`, in id order — built once per set on the
    /// first call and shared by every later hand-out.
    pub(crate) fn strings<'a>(
        &self,
        set: LabelSetId,
        name_of: impl Fn(LabelId) -> &'a str,
    ) -> Arc<Vec<String>> {
        let entry = self.entry(set);
        let strings = entry.strings.get_or_init(|| {
            let labels: Vec<String> = entry
                .ids
                .iter()
                .map(|&id| name_of(id).to_string())
                .collect();
            let string_bytes = labels.iter().map(|label| label.len() as u64).sum();
            self.bytes.fetch_add(
                crate::memory::label_set_strings_bytes(entry.ids.len(), string_bytes),
                Ordering::Relaxed,
            );
            Arc::new(labels)
        });
        Arc::clone(strings)
    }

    /// The successor set carrying `label` — a sorted insert then intern, never
    /// a mutation of a stored list. `set` itself when it already carries it.
    ///
    /// Test-only: the label mutations intern the whole successor list once
    /// ([`LabelSets::intern`]), so the redo estimate prices exactly the sets
    /// a write mints; the single-label transition stays as the table's
    /// reference spelling of the set algebra.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn with_label(&self, set: LabelSetId, label: LabelId) -> LabelSetId {
        let ids = self.ids(set);
        let Err(at) = ids.binary_search(&label) else {
            return set;
        };
        let mut next = Vec::with_capacity(ids.len() + 1);
        next.extend_from_slice(&ids[..at]);
        next.push(label);
        next.extend_from_slice(&ids[at..]);
        self.intern(&next)
    }

    /// The successor set without `label` — a sorted remove then intern. `set`
    /// itself when it does not carry it. Test-only, beside
    /// [`LabelSets::with_label`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn without_label(&self, set: LabelSetId, label: LabelId) -> LabelSetId {
        let ids = self.ids(set);
        let Ok(at) = ids.binary_search(&label) else {
            return set;
        };
        let mut next = Vec::with_capacity(ids.len() - 1);
        next.extend_from_slice(&ids[..at]);
        next.extend_from_slice(&ids[at + 1..]);
        self.intern(&next)
    }

    fn entry(&self, set: LabelSetId) -> &SetEntry {
        let (seg, off) = locate(set.raw());
        self.segments[seg]
            .get()
            .and_then(|segment| segment[off].get())
            .map(Arc::as_ref)
            .expect("interned label set id is published before use")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use super::*;

    fn ids(raw: &[u32]) -> Vec<LabelId> {
        raw.iter().copied().map(LabelId::from_raw).collect()
    }

    #[test]
    fn first_id_after_empty_is_one() {
        let sets = LabelSets::default();
        assert!(sets.ids(LabelSetId::from_raw(0)).is_empty());
        let one = sets.intern(&ids(&[7]));
        assert_eq!(one.raw(), 1);
        assert_eq!(sets.ids(one), ids(&[7]).as_slice());
    }

    #[test]
    fn intern_is_idempotent() {
        let sets = LabelSets::default();
        let a = sets.intern(&ids(&[1, 2]));
        assert_eq!(sets.intern(&ids(&[1, 2])), a);
        assert_ne!(sets.intern(&ids(&[1, 3])), a);
        assert_eq!(sets.len(), 3, "the empty set, [1,2], and [1,3]");
        assert!(sets.bytes() > 0);
    }

    #[test]
    fn concurrent_intern_gives_one_id_per_set() {
        let sets = Arc::new(LabelSets::default());
        // 50 distinct two-label sets, all sorted.
        let distinct: Vec<Vec<LabelId>> = (0..50u32).map(|k| ids(&[k, k + 1000])).collect();
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let sets = Arc::clone(&sets);
                let distinct = distinct.clone();
                std::thread::spawn(move || {
                    let mut seen = Vec::new();
                    for round in 0..8 {
                        for n in 0..distinct.len() {
                            let set = &distinct[(n + t * 7 + round) % distinct.len()];
                            seen.push((set.clone(), sets.intern(set)));
                        }
                    }
                    seen
                })
            })
            .collect();
        let mut per_set: std::collections::HashMap<Vec<LabelId>, LabelSetId> =
            std::collections::HashMap::new();
        for h in handles {
            for (set, id) in h.join().unwrap() {
                if let Some(prev) = per_set.get(&set) {
                    assert_eq!(*prev, id, "one set minted two ids");
                } else {
                    per_set.insert(set, id);
                }
            }
        }
        // Every witness resolves to its set, and the ids are all distinct.
        let minted: HashSet<u32> = per_set.values().map(|id| id.raw()).collect();
        assert_eq!(minted.len(), distinct.len());
        for (set, id) in &per_set {
            assert_eq!(sets.ids(*id), set.as_slice());
        }
    }

    #[test]
    fn transitions_round_trip() {
        let sets = LabelSets::default();
        let a = LabelId::from_raw(1);
        let b = LabelId::from_raw(2);
        let s = sets.intern(&ids(&[1, 2]));
        let bare = sets.without_label(s, a);
        assert_eq!(sets.ids(bare), ids(&[2]).as_slice());
        // Removing a label the set does not carry is a no-op, as is adding
        // one it already carries.
        assert_eq!(sets.without_label(s, LabelId::from_raw(9)), s);
        assert_eq!(sets.with_label(s, b), s);
        // `with(without(s, l), l) == s`.
        assert_eq!(sets.with_label(bare, a), s);
        // The successor of the empty set is a singleton, and it round-trips.
        let singleton = sets.with_label(LabelSetId::from_raw(0), a);
        assert_eq!(sets.ids(singleton), ids(&[1]).as_slice());
        assert_eq!(sets.without_label(singleton, a), LabelSetId::from_raw(0));
    }

    #[test]
    fn strings_are_built_exactly_once() {
        let sets = LabelSets::default();
        let set = sets.intern(&ids(&[3, 5]));
        let name = |id: LabelId| match id.raw() {
            3 => "Person",
            5 => "Admin",
            other => panic!("unexpected label id {other}"),
        };
        let first = sets.strings(set, name);
        let second = sets.strings(set, name);
        assert!(
            Arc::ptr_eq(&first, &second),
            "a set's strings are built once and shared"
        );
        assert_eq!(*first, vec!["Person".to_string(), "Admin".to_string()]);
    }

    #[test]
    fn intern_normalizes_unsorted_and_duplicate_lists() {
        let sets = LabelSets::default();
        let canonical = sets.intern(&ids(&[1, 2]));
        assert_eq!(sets.intern(&ids(&[2, 1])), canonical);
        assert_eq!(sets.intern(&ids(&[2, 1, 2, 1])), canonical);
        assert_eq!(sets.len(), 2, "the empty set and [1,2]");
        assert_eq!(sets.get(&ids(&[1, 2])), Some(canonical));
        assert_eq!(sets.get(&ids(&[1, 3])), None);
    }

    #[test]
    fn a_set_charges_its_table_entry_and_its_strings_once() {
        let sets = LabelSets::default();
        let base = sets.bytes();
        let set = sets.intern(&ids(&[3, 5]));
        assert_eq!(
            sets.bytes() - base,
            crate::memory::label_set_table_bytes(2),
            "the table entry is charged when the set is minted"
        );
        let name = |id: LabelId| match id.raw() {
            3 => "Person",
            5 => "Admin",
            other => panic!("unexpected label id {other}"),
        };
        let _ = sets.strings(set, name);
        let built = sets.bytes();
        let string_bytes = ("Person".len() + "Admin".len()) as u64;
        assert_eq!(
            built - base,
            crate::memory::label_set_table_bytes(2)
                + crate::memory::label_set_strings_bytes(2, string_bytes),
            "the strings are charged once, when built"
        );
        let _ = sets.strings(set, name);
        assert_eq!(sets.bytes(), built, "a second hand-out charges nothing");
    }

    #[test]
    #[should_panic(expected = "interned label set id is published before use")]
    fn unknown_id_panics() {
        let sets = LabelSets::default();
        let _ = sets.ids(LabelSetId::from_raw(999));
    }

    #[test]
    fn segment_boundary() {
        let sets = LabelSets::default();
        // Set id 64 is the first slot of segment 1 (segment 0 holds 64);
        // singletons take ids 1..=70, so id 64's set is the label 63.
        let mut by_id = Vec::new();
        for raw in 0..70u32 {
            by_id.push(sets.intern(&ids(&[raw])));
        }
        assert_eq!(by_id[63].raw(), 64);
        for (raw, id) in by_id.iter().enumerate() {
            assert_eq!(*id, LabelSetId::from_raw(raw as u32 + 1));
            assert_eq!(sets.ids(*id), ids(&[raw as u32]).as_slice());
        }
        assert_eq!(sets.ids(LabelSetId::from_raw(64)), ids(&[63]).as_slice());
    }
}
