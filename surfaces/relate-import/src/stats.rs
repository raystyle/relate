//! Per-table property counts, kept while rows spill (ADR-0864). The
//! checkpoint writer picks a kind's promoted columns from how many of its
//! rows carry each key and with what shape; the importer sees every value
//! once, as it spills the row, so it counts then and the writer skips its
//! walk over every row. The counts are the global ones the engine keeps for
//! a live graph, by the same classifier.

use relate_core::Value;
use relate_engine_api::{GlobalCounts, KeyCounts, ValueShape};
use rustc_hash::FxHashMap;

/// One entity table's rows and, per interned key id, the shapes of the
/// values they carry.
#[derive(Default)]
pub(crate) struct TableCounts {
    rows: u64,
    keys: FxHashMap<u32, KeyCounts>,
    /// The key ids of the row being counted, to skip an earlier occurrence.
    seen: Vec<u32>,
}

impl TableCounts {
    /// The rows counted so far.
    pub(crate) fn rows(&self) -> u64 {
        self.rows
    }

    /// Count one more row whose properties are `entries`, each an interned
    /// key id with its value, in the row's order. A key named twice in one
    /// row reads back as its last value (the decode keeps the last), so only
    /// its last occurrence counts: the one home of last-value-wins for the
    /// counts (ADR-0864). Each value is classified by the shared classifier;
    /// a null is absent and counts nowhere.
    pub(crate) fn row<'v>(&mut self, entries: impl DoubleEndedIterator<Item = (u32, &'v Value)>) {
        self.rows += 1;
        self.seen.clear();
        for (key, value) in entries.rev() {
            if self.seen.contains(&key) {
                continue;
            }
            self.seen.push(key);
            if let Some(shape) = ValueShape::of_value(value) {
                self.keys.entry(key).or_default().add(shape);
            }
        }
    }

    /// The table's counts, key names from `names` (indexed by key id).
    pub(crate) fn global(&self, names: &[String]) -> GlobalCounts {
        let mut counts = GlobalCounts {
            rows: self.rows,
            ..GlobalCounts::default()
        };
        for (key, key_counts) in &self.keys {
            counts
                .keys
                .entry(names[*key as usize].clone())
                .or_default()
                .merge(key_counts);
        }
        counts
    }
}
