use std::hash::Hash;

use relate_core::{Result, Value};

use crate::hash_seed::IdMap;
use crate::overlay::{ExecGraph, RetainedTotal};
use crate::row::Row;

pub(super) enum BuildStorage<K, V> {
    Multiplicity(IdMap<K, u64>),
    Rows(IdMap<K, Vec<V>>),
}

impl<K: Eq + Hash, V> BuildStorage<K, V> {
    pub(super) fn multiplicity() -> Self {
        Self::Multiplicity(IdMap::default())
    }

    pub(super) fn rows() -> Self {
        Self::Rows(IdMap::default())
    }

    fn contains_key(&self, key: &K) -> bool {
        match self {
            Self::Multiplicity(counts) => counts.contains_key(key),
            Self::Rows(rows) => rows.contains_key(key),
        }
    }
}

pub(super) struct ChargedBuildTable<K, V> {
    storage: BuildStorage<K, V>,
    charge: RetainedTotal,
    build_rows: u64,
}

impl<K: Eq + Hash, V> ChargedBuildTable<K, V> {
    pub(super) fn new(graph: &ExecGraph<'_>, storage: BuildStorage<K, V>) -> Result<Self> {
        Ok(Self {
            storage,
            charge: graph.retain_bytes(0)?,
            build_rows: 0,
        })
    }

    pub(super) fn land(
        &mut self,
        graph: &ExecGraph<'_>,
        key: K,
        build_entry: impl FnOnce() -> V,
        entry_values: impl FnOnce(&V) -> &[Value],
    ) -> Result<()> {
        self.build_rows += 1;
        let existed = self.storage.contains_key(&key);
        match &mut self.storage {
            BuildStorage::Multiplicity(counts) => {
                *counts.entry(key).or_default() += 1;
            }
            BuildStorage::Rows(rows) => {
                let entry = build_entry();
                self.charge.add_row(graph, entry_values(&entry))?;
                rows.entry(key).or_default().push(entry);
            }
        }
        if !existed {
            self.charge
                .add_bytes(graph, crate::workspace::map_entries_bytes(1))?;
        }
        Ok(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.build_rows == 0
    }

    pub(super) fn build_rows(&self) -> u64 {
        self.build_rows
    }

    pub(super) fn storage(&self) -> &BuildStorage<K, V> {
        &self.storage
    }

    pub(super) fn distinct_len(&self) -> u64 {
        match &self.storage {
            BuildStorage::Multiplicity(counts) => counts.len() as u64,
            BuildStorage::Rows(rows) => rows.len() as u64,
        }
    }
}

impl<K: Copy + Eq + Hash, V> ChargedBuildTable<K, V> {
    pub(super) fn distinct_keys(&self) -> Vec<K> {
        match &self.storage {
            BuildStorage::Multiplicity(counts) => counts.keys().copied().collect(),
            BuildStorage::Rows(rows) => rows.keys().copied().collect(),
        }
    }
}

pub(super) fn merge_missing_columns(probe_row: &Row, build_row: &Row) -> Row {
    let mut merged = probe_row.clone();
    for (k, v) in build_row.iter() {
        if !merged.contains_key(k) {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged
}
