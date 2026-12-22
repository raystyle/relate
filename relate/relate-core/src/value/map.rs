//! Tiered map value (`Value::Map`). A `BTreeMap` leaf reserves eleven
//! key/value slots, so a one-key map value paid roughly a kilobyte (node,
//! `Arc` header, key allocation) and a list of 500k one-key maps cost ~590 MB
//! against ~40 MB for one-element lists. This map keeps the sorted entries
//! in a fitted `Vec` (no allocation when empty, one slot for one entry — the
//! [`super::props::reserved_slot_count`] reservation the workspace meter charges) up to
//! [`SMALL_MAX`] entries, then promotes to a `BTreeMap` so large maps keep
//! logarithmic insert. Demotion waits until the map falls to [`DEMOTE_AT`]
//! entries, so a map oscillating around the threshold does not rebuild its
//! storage on every insert/remove.

use std::collections::btree_map;
use std::collections::BTreeMap;
use std::iter::FusedIterator;
use std::slice;

use serde::de::{Deserializer, MapAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};

use super::props::{fit_entries, sort_dedup_last};
use super::Value;

/// A small map promotes to a `BTreeMap` when an insert would exceed this.
pub(crate) const SMALL_MAX: usize = 16;
/// A large map demotes to the fitted vector at or below this (hysteresis).
pub(crate) const DEMOTE_AT: usize = 8;

#[derive(Clone, Debug)]
enum Storage {
    Small(Vec<(String, Value)>),
    Large(BTreeMap<String, Value>),
}

/// Sorted string-keyed map of [`Value`]s with fitted small-map storage.
#[derive(Clone, Debug)]
pub struct ValueMap {
    storage: Storage,
}

impl Default for ValueMap {
    fn default() -> Self {
        Self::new()
    }
}

impl ValueMap {
    pub fn new() -> Self {
        Self {
            storage: Storage::Small(Vec::new()),
        }
    }

    pub fn len(&self) -> usize {
        match &self.storage {
            Storage::Small(entries) => entries.len(),
            Storage::Large(map) => map.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the entries live in the `BTreeMap` tier.
    #[cfg(test)]
    fn is_large(&self) -> bool {
        matches!(self.storage, Storage::Large(_))
    }

    /// Slots reserved by the small tier; `None` in the large tier.
    #[cfg(test)]
    fn slot_capacity(&self) -> Option<usize> {
        match &self.storage {
            Storage::Small(entries) => Some(entries.capacity()),
            Storage::Large(_) => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match &self.storage {
            Storage::Small(entries) => small_index(entries, key).ok().map(|i| &entries[i].1),
            Storage::Large(map) => map.get(key),
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match &mut self.storage {
            Storage::Small(entries) => small_index(entries, key).ok().map(|i| &mut entries[i].1),
            Storage::Large(map) => map.get_mut(key),
        }
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn insert(&mut self, key: String, value: Value) -> Option<Value> {
        match &mut self.storage {
            Storage::Small(entries) => match small_index(entries, &key) {
                Ok(i) => Some(std::mem::replace(&mut entries[i].1, value)),
                Err(at) => {
                    entries.insert(at, (key, value));
                    self.storage = Storage::from_sorted(std::mem::take(entries));
                    None
                }
            },
            Storage::Large(map) => map.insert(key, value),
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<Value> {
        match &mut self.storage {
            Storage::Small(entries) => {
                let i = small_index(entries, key).ok()?;
                let (_, value) = entries.remove(i);
                fit_entries(entries);
                Some(value)
            }
            Storage::Large(map) => {
                let removed = map.remove(key);
                if map.len() <= DEMOTE_AT {
                    self.storage = Storage::from_sorted(std::mem::take(map).into_iter().collect());
                }
                removed
            }
        }
    }

    pub fn iter(&self) -> Iter<'_> {
        match &self.storage {
            Storage::Small(entries) => Iter::Small(entries.iter()),
            Storage::Large(map) => Iter::Large(map.iter()),
        }
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &String> + ExactSizeIterator {
        self.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> Values<'_> {
        Values(self.iter())
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Value> {
        let (small, large) = match &mut self.storage {
            Storage::Small(entries) => (Some(entries.iter_mut().map(|(_, v)| v)), None),
            Storage::Large(map) => (None, Some(map.values_mut())),
        };
        small
            .into_iter()
            .flatten()
            .chain(large.into_iter().flatten())
    }
}

fn small_index(entries: &[(String, Value)], key: &str) -> Result<usize, usize> {
    entries.binary_search_by(|(have, _)| have.as_str().cmp(key))
}

/// Borrowed iterator in key order.
#[derive(Clone)]
pub enum Iter<'a> {
    Small(slice::Iter<'a, (String, Value)>),
    Large(btree_map::Iter<'a, String, Value>),
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a String, &'a Value);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Iter::Small(it) => it.next().map(|(k, v)| (k, v)),
            Iter::Large(it) => it.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Iter::Small(it) => it.size_hint(),
            Iter::Large(it) => it.size_hint(),
        }
    }
}

impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Iter::Small(it) => it.next_back().map(|(k, v)| (k, v)),
            Iter::Large(it) => it.next_back(),
        }
    }
}

impl ExactSizeIterator for Iter<'_> {}
impl FusedIterator for Iter<'_> {}

/// Borrowed value iterator in key order.
#[derive(Clone)]
pub struct Values<'a>(Iter<'a>);

impl<'a> Iterator for Values<'a> {
    type Item = &'a Value;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(_, v)| v)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for Values<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|(_, v)| v)
    }
}

impl ExactSizeIterator for Values<'_> {}

/// Owning iterator in key order.
pub enum IntoIter {
    Small(std::vec::IntoIter<(String, Value)>),
    Large(btree_map::IntoIter<String, Value>),
}

impl Iterator for IntoIter {
    type Item = (String, Value);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            IntoIter::Small(it) => it.next(),
            IntoIter::Large(it) => it.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            IntoIter::Small(it) => it.size_hint(),
            IntoIter::Large(it) => it.size_hint(),
        }
    }
}

impl DoubleEndedIterator for IntoIter {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            IntoIter::Small(it) => it.next_back(),
            IntoIter::Large(it) => it.next_back(),
        }
    }
}

impl ExactSizeIterator for IntoIter {}
impl FusedIterator for IntoIter {}

impl<'a> IntoIterator for &'a ValueMap {
    type Item = (&'a String, &'a Value);
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

impl IntoIterator for ValueMap {
    type Item = (String, Value);
    type IntoIter = IntoIter;

    fn into_iter(self) -> IntoIter {
        match self.storage {
            Storage::Small(entries) => IntoIter::Small(entries.into_iter()),
            Storage::Large(map) => IntoIter::Large(map.into_iter()),
        }
    }
}

impl FromIterator<(String, Value)> for ValueMap {
    /// Sorts and de-duplicates (the last duplicate wins, as `BTreeMap`
    /// collection does) once, then fits the storage — no per-insert shifting.
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(iter: I) -> Self {
        Self::from_sorted(sort_dedup_last(iter.into_iter().collect()))
    }
}

impl Extend<(String, Value)> for ValueMap {
    fn extend<I: IntoIterator<Item = (String, Value)>>(&mut self, iter: I) {
        for (key, value) in iter {
            self.insert(key, value);
        }
    }
}

impl Storage {
    /// The one tier decision: sorted, de-duplicated entries land in the
    /// fitted vector up to [`SMALL_MAX`], in a `BTreeMap` beyond.
    fn from_sorted(mut entries: Vec<(String, Value)>) -> Self {
        if entries.len() > SMALL_MAX {
            Storage::Large(entries.into_iter().collect())
        } else {
            fit_entries(&mut entries);
            Storage::Small(entries)
        }
    }
}

impl ValueMap {
    fn from_sorted(entries: Vec<(String, Value)>) -> Self {
        Self {
            storage: Storage::from_sorted(entries),
        }
    }
}

impl From<BTreeMap<String, Value>> for ValueMap {
    fn from(map: BTreeMap<String, Value>) -> Self {
        if map.len() > SMALL_MAX {
            Self {
                storage: Storage::Large(map),
            }
        } else {
            Self::from_sorted(map.into_iter().collect())
        }
    }
}

impl From<&super::PropertyMap> for ValueMap {
    /// Entries are already sorted and unique: one copy, no `BTreeMap`.
    fn from(map: &super::PropertyMap) -> Self {
        Self::from_sorted(map.entries().to_vec())
    }
}

impl From<super::PropertyMap> for ValueMap {
    fn from(map: super::PropertyMap) -> Self {
        Self::from_sorted(map.into_entries())
    }
}

impl From<ValueMap> for super::PropertyMap {
    /// The small tier's sorted entries move across; only the large tier
    /// collects.
    fn from(map: ValueMap) -> Self {
        match map.storage {
            Storage::Small(entries) => super::PropertyMap::from_sorted(entries),
            Storage::Large(map) => map.into(),
        }
    }
}

impl From<ValueMap> for BTreeMap<String, Value> {
    fn from(map: ValueMap) -> Self {
        match map.storage {
            Storage::Small(entries) => entries.into_iter().collect(),
            Storage::Large(map) => map,
        }
    }
}

impl<const N: usize> From<[(String, Value); N]> for ValueMap {
    fn from(entries: [(String, Value); N]) -> Self {
        entries.into_iter().collect()
    }
}

impl PartialEq for ValueMap {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl PartialEq<BTreeMap<String, Value>> for ValueMap {
    fn eq(&self, other: &BTreeMap<String, Value>) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl std::ops::Index<&str> for ValueMap {
    type Output = Value;

    fn index(&self, key: &str) -> &Value {
        self.get(key)
            .unwrap_or_else(|| panic!("missing map key {key}"))
    }
}

impl Serialize for ValueMap {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.len()))?;
        for (key, value) in self {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for ValueMap {
    /// Reads the entries straight into the sorted fitted storage; no
    /// intermediate `BTreeMap` leaf per decoded map.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;

        impl<'de> Visitor<'de> for Entries {
            type Value = ValueMap;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of string keys to values")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<ValueMap, A::Error> {
                let mut entries = Vec::with_capacity(access.size_hint().unwrap_or(0).min(4096));
                while let Some(entry) = access.next_entry::<String, Value>()? {
                    entries.push(entry);
                }
                Ok(entries.into_iter().collect())
            }
        }

        deserializer.deserialize_map(Entries)
    }
}

#[cfg(test)]
#[path = "map_tests.rs"]
mod tests;
