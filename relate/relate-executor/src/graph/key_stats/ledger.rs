//! The published statistics' byte budget and its priority: structured keys
//! outrank text keys, which are the first evicted. The one place the
//! priority is applied, and the one record of which keys are published
//! (the consult map in [`super::KeyStatsState`] is only the read path,
//! mutated together with this ledger under its lock).

use std::collections::HashMap;
use std::sync::Arc;

use relate_names::{LabelId, PropKeyId};
use relate_planner::KeyStats;

use super::gate::KeyClass;
use super::{Published, BUDGET_BYTES};

#[derive(Debug)]
struct Charge {
    bytes: usize,
    class: KeyClass,
}

#[derive(Debug)]
pub(super) struct Ledger {
    budget: usize,
    used: usize,
    entries: HashMap<(LabelId, PropKeyId), Charge>,
}

impl Default for Ledger {
    fn default() -> Self {
        Self::with_budget(BUDGET_BYTES)
    }
}

impl Ledger {
    pub(super) fn with_budget(budget: usize) -> Self {
        Self {
            budget,
            used: 0,
            entries: HashMap::new(),
        }
    }

    /// Reserve `bytes` for `key`. `Some(evicted)` when it fits, the text keys
    /// that made room (the caller removes their statistics); `None` when it
    /// does not: a text key never evicts, and a structured key evicts only
    /// when evicting every text key would make room, so a rejected key
    /// disturbs nothing.
    pub(super) fn admit(
        &mut self,
        key: (LabelId, PropKeyId),
        bytes: usize,
        class: KeyClass,
    ) -> Option<Vec<(LabelId, PropKeyId)>> {
        debug_assert!(
            !self.entries.contains_key(&key),
            "a key is charged once; release it before admitting it again"
        );
        let mut evicted = Vec::new();
        if self.used + bytes > self.budget {
            if class == KeyClass::Text {
                return None;
            }
            let mut text: Vec<((LabelId, PropKeyId), usize)> = self
                .entries
                .iter()
                .filter(|(_, c)| c.class == KeyClass::Text)
                .map(|(k, c)| (*k, c.bytes))
                .collect();
            let reclaimable: usize = text.iter().map(|(_, b)| b).sum();
            if self.used - reclaimable + bytes > self.budget {
                return None;
            }
            text.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            for (victim, victim_bytes) in text {
                if self.used + bytes <= self.budget {
                    break;
                }
                self.entries.remove(&victim);
                self.used -= victim_bytes;
                evicted.push(victim);
            }
        }
        self.used += bytes;
        self.entries.insert(key, Charge { bytes, class });
        Some(evicted)
    }

    /// Charge `stats` for `key` and, when it fits, publish it into the
    /// consult map, removing the text keys that made room: the one apply of
    /// the ledger's decision to the map. Whether `key` was published.
    pub(super) fn publish(
        &mut self,
        published: &Published,
        key: (LabelId, PropKeyId),
        class: KeyClass,
        stats: KeyStats,
    ) -> bool {
        let Some(evicted) = self.admit(key, super::approx_bytes(&stats), class) else {
            return false;
        };
        for victim in evicted {
            published.remove(&victim);
        }
        published.insert(key, Arc::new(stats));
        true
    }

    /// Release every key of `label` and drop each from the consult map:
    /// whether any was published.
    pub(super) fn evict_label(&mut self, label: LabelId, published: &Published) -> bool {
        let released = self.release_label(label);
        for key in &released {
            published.remove(key);
        }
        !released.is_empty()
    }

    /// Release every key of `label`; the keys released. Membership is read
    /// from the entries themselves, so a key an earlier eviction removed is
    /// never listed.
    pub(super) fn release_label(&mut self, label: LabelId) -> Vec<(LabelId, PropKeyId)> {
        let keys: Vec<(LabelId, PropKeyId)> = self
            .entries
            .keys()
            .filter(|(l, _)| *l == label)
            .copied()
            .collect();
        for key in &keys {
            if let Some(charge) = self.entries.remove(key) {
                self.used -= charge.bytes;
            }
        }
        keys
    }

    #[cfg(test)]
    pub(super) fn used(&self) -> usize {
        self.used
    }

    #[cfg(test)]
    pub(super) fn holds(&self, key: &(LabelId, PropKeyId)) -> bool {
        self.entries.contains_key(key)
    }
}
