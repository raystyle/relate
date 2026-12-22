//! One token dictionary (ADR-0900): an append-only string↔id table for a
//! single kind of token, ids dense from 0 in first-seen order.
//!
//! Reads of id→string are lock-free: a segmented table whose segments are
//! allocated once and never move, so a published entry is a plain index
//! with no `Arc` clone. string→id keeps a randomly-seeded hash map (the
//! names are client-chosen, ADR-0355) that only the intern path and
//! plan-time resolution touch.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use dashmap::DashMap;

use super::segmented::{locate, segment_len, SEGMENTS};

/// A typed id of one dictionary: `raw` round-trips through the id space the
/// dictionary mints.
pub(crate) trait DictId: Copy {
    fn from_raw(raw: u32) -> Self;
    fn raw(self) -> u32;
}

macro_rules! dict_id {
    ($($t:ty),*) => {$(
        impl DictId for $t {
            #[inline] fn from_raw(raw: u32) -> Self { <$t>::from_raw(raw) }
            #[inline] fn raw(self) -> u32 { <$t>::raw(self) }
        }
    )*};
}
dict_id!(
    relate_names::LabelId,
    relate_names::RelTypeId,
    relate_names::PropKeyId
);

type Segment = Box<[OnceLock<Arc<str>>]>;

pub(crate) struct TokenDict<K> {
    to_id: DashMap<Arc<str>, u32>,
    /// Lock-free id→string: `segments[k]` is allocated on first use and
    /// never reallocated, and each slot is written once.
    segments: [OnceLock<Segment>; SEGMENTS],
    next_id: AtomicU32,
    /// Retained bytes: distinct interned strings, counted once.
    bytes: AtomicU64,
    kind: PhantomData<fn() -> K>,
}

impl<K: DictId> std::fmt::Debug for TokenDict<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenDict")
            .field("len", &self.len())
            .field("bytes", &self.bytes())
            .finish()
    }
}

impl<K> Default for TokenDict<K> {
    fn default() -> Self {
        Self {
            to_id: DashMap::new(),
            segments: std::array::from_fn(|_| OnceLock::new()),
            next_id: AtomicU32::new(0),
            bytes: AtomicU64::new(0),
            kind: PhantomData,
        }
    }
}

impl<K: DictId> TokenDict<K> {
    pub(crate) fn len(&self) -> usize {
        self.next_id.load(Ordering::Acquire) as usize
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub(crate) fn get_id(&self, name: &str) -> Option<K> {
        self.to_id.get(name).map(|v| K::from_raw(*v))
    }

    pub(crate) fn intern(&self, name: &str) -> K {
        if let Some(id) = self.to_id.get(name) {
            return K::from_raw(*id);
        }
        // `entry` holds the shard write lock, so a concurrent `intern` of the
        // same name takes the occupied arm and both callers get one id.
        match self.to_id.entry(Arc::from(name)) {
            dashmap::mapref::entry::Entry::Occupied(e) => K::from_raw(*e.get()),
            dashmap::mapref::entry::Entry::Vacant(e) => {
                let arc = Arc::clone(e.key());
                let id = self.next_id.fetch_add(1, Ordering::AcqRel);
                // Publish id→string before the id is reachable via `to_id`,
                // so a `get(id)` that sees the id always finds the string.
                let (seg, off) = locate(id);
                let segment = self.segments[seg]
                    .get_or_init(|| (0..segment_len(seg)).map(|_| OnceLock::new()).collect());
                segment[off]
                    .set(arc)
                    .expect("a dictionary slot is written once");
                e.insert(id);
                self.bytes.fetch_add(
                    crate::memory::interned_string_bytes(name.len()),
                    Ordering::Relaxed,
                );
                K::from_raw(id)
            }
        }
    }

    /// The name of `id`. Every reachable id was published by
    /// [`TokenDict::intern`] before use, so a miss is a bug, not data.
    #[inline]
    pub(crate) fn name(&self, id: K) -> &str {
        let (seg, off) = locate(id.raw());
        self.segments[seg]
            .get()
            .and_then(|s| s[off].get())
            .map(|a| &**a)
            .expect("interned id is published before use")
    }

    /// The shared `Arc<str>` of `id` — a refcount bump, never a copy. For a
    /// holder that stores the spelling beside the id (the live record's
    /// `type_name`), so the store keeps one string per distinct name.
    /// Published before use exactly like [`TokenDict::name`].
    #[inline]
    pub(crate) fn name_arc(&self, id: K) -> Arc<str> {
        let (seg, off) = locate(id.raw());
        self.segments[seg]
            .get()
            .and_then(|s| s[off].get())
            .map(Arc::clone)
            .expect("interned id is published before use")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use relate_names::LabelId;

    #[test]
    fn first_id_is_zero_and_ids_are_dense() {
        let d = TokenDict::<LabelId>::default();
        let ids: Vec<u32> = (0..200).map(|n| d.intern(&format!("L{n}")).raw()).collect();
        assert_eq!(ids, (0..200).collect::<Vec<_>>());
        for n in 0..200u32 {
            assert_eq!(d.name(LabelId::from_raw(n)), format!("L{n}"));
        }
        assert_eq!(d.len(), 200);
    }

    #[test]
    fn locate_covers_segment_boundaries() {
        assert_eq!(locate(0), (0, 0));
        assert_eq!(locate(63), (0, 63));
        assert_eq!(locate(64), (1, 0));
        assert_eq!(locate(191), (1, 127));
        assert_eq!(locate(192), (2, 0));
        let (seg, _) = locate(u32::MAX);
        assert!(seg < SEGMENTS);
    }

    #[test]
    fn intern_is_idempotent_and_get_id_misses() {
        let d = TokenDict::<LabelId>::default();
        let a = d.intern("Person");
        assert_eq!(d.intern("Person"), a);
        assert_eq!(d.get_id("Person"), Some(a));
        assert_eq!(d.get_id("Absent"), None);
        assert!(d.bytes() > 0);
    }

    #[test]
    #[should_panic(expected = "interned id is published before use")]
    fn unknown_id_panics() {
        let d = TokenDict::<LabelId>::default();
        let _ = d.name(LabelId::from_raw(0));
    }

    #[test]
    fn concurrent_intern_gives_one_id_per_name() {
        let d = Arc::new(TokenDict::<LabelId>::default());
        let words: Vec<String> = (0..300).map(|n| format!("label-{n}")).collect();
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let d = Arc::clone(&d);
                let words = words.clone();
                std::thread::spawn(move || {
                    for round in 0..8 {
                        for n in 0..words.len() {
                            let w = &words[(n + t * 7 + round) % words.len()];
                            let id = d.intern(w);
                            assert_eq!(d.name(id), w.as_str());
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let mut ids: Vec<u32> = words.iter().map(|w| d.intern(w).raw()).collect();
        ids.sort_unstable();
        assert_eq!(ids, (0..300).collect::<Vec<_>>());
    }
}
