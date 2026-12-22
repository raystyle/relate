//! Label-posting reclamation at the apply point (ADR-0595), split out of
//! `graph/index.rs` so `index.rs` keeps the index map lifecycle while this
//! module owns the pending/deferred candidate queue, the horizon-keyed
//! deferral policy, and the per-posting fate drain.

use std::collections::BTreeSet;

use relate_core::NodeId;
use relate_names::LabelId;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{Graph, LiveNode};

/// Hard cap on deferred `(label, node)` suspects retained across a long-lived
/// snapshot pin (~4 MiB worst case per graph); removals beyond the cap fall
/// back to lazy visibility filtering and GC compaction rather than growing
/// uncharged heap.
const MAX_DEFERRED_SUSPECTS: usize = 65_536;

#[derive(Debug)]
struct DeferredSuspects {
    entries: BTreeSet<(u64, LabelId, NodeId)>,
    position: FxHashMap<(LabelId, NodeId), u64>,
    cap: usize,
}

impl Default for DeferredSuspects {
    fn default() -> Self {
        Self::with_cap(MAX_DEFERRED_SUSPECTS)
    }
}

impl DeferredSuspects {
    fn with_cap(cap: usize) -> Self {
        Self {
            entries: BTreeSet::new(),
            position: FxHashMap::default(),
            cap,
        }
    }

    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn insert(&mut self, lid: LabelId, id: NodeId, unlock_ts: u64) {
        if let Some(&old_ts) = self.position.get(&(lid, id)) {
            if old_ts == unlock_ts {
                return;
            }
            self.entries.remove(&(old_ts, lid, id));
        } else if self.position.len() >= self.cap {
            return;
        }
        self.position.insert((lid, id), unlock_ts);
        self.entries.insert((unlock_ts, lid, id));
    }

    fn pop_ready(&mut self, horizon: u64, out: &mut FxHashMap<LabelId, FxHashSet<NodeId>>) {
        if self.entries.first().is_none_or(|&(ts, _, _)| ts > horizon) {
            return;
        }
        let remaining = match horizon.checked_add(1) {
            Some(cutoff) => self
                .entries
                .split_off(&(cutoff, LabelId::from_raw(0), i64::MIN)),
            None => BTreeSet::new(),
        };
        let ready = std::mem::replace(&mut self.entries, remaining);
        for (_, lid, id) in ready {
            self.position.remove(&(lid, id));
            out.entry(lid).or_default().insert(id);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.position.clear();
    }
}

#[derive(Debug, Default)]
pub(super) struct LabelSuspects {
    pending: FxHashMap<LabelId, FxHashSet<NodeId>>,
    deferred: DeferredSuspects,
}

impl LabelSuspects {
    fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.deferred.is_empty()
    }

    pub(super) fn insert(&mut self, lid: LabelId, id: NodeId) {
        self.pending.entry(lid).or_default().insert(id);
    }

    fn take_ready(&mut self, horizon: u64) -> FxHashMap<LabelId, FxHashSet<NodeId>> {
        let mut ready = std::mem::take(&mut self.pending);
        self.deferred.pop_ready(horizon, &mut ready);
        ready
    }

    pub(super) fn clear(&mut self) {
        self.pending.clear();
        self.deferred.clear();
    }
}

#[derive(Debug)]
enum PostingFate {
    Live,
    Pinned(u64),
    Dead,
}

impl Graph {
    /// Drain the reclamation candidates at the apply point (ADR-0595).
    /// Lock order: the `label_suspects` guard drops before any `nodes` guard
    /// is taken for fate checks, and removals under `label_index` come last.
    pub(super) fn drain_label_suspects(&self) {
        let (horizon, ready) = {
            let mut suspects = self.indexes.label_suspects.lock().unwrap();
            if suspects.is_empty() {
                return;
            }
            let horizon = self.gc_horizon();
            let ready = suspects.take_ready(horizon);
            (horizon, ready)
        };
        if ready.is_empty() {
            return;
        }
        let mut pinned = Vec::new();
        let mut dead_by_label = Vec::new();
        for (lid, ids) in ready {
            let mut dead = Vec::new();
            for id in ids {
                match self.label_posting_fate(id, lid, horizon) {
                    PostingFate::Live => {}
                    PostingFate::Pinned(unlock_ts) => pinned.push((lid, id, unlock_ts)),
                    PostingFate::Dead => dead.push(id),
                }
            }
            if !dead.is_empty() {
                dead_by_label.push((lid, dead));
            }
        }
        if !pinned.is_empty() {
            let mut suspects = self.indexes.label_suspects.lock().unwrap();
            for (lid, id, unlock_ts) in pinned {
                suspects.deferred.insert(lid, id, unlock_ts);
            }
        }
        for (lid, dead) in dead_by_label {
            if let Some(mut set) = self.indexes.label_index.get_mut(&lid) {
                for id in dead {
                    set.remove(&id);
                }
            }
        }
    }

    /// Classify one reclamation candidate against `horizon` (ADR-0595): `Live`
    /// if the canonical live version (`Chain::live`) carries `lid`,
    /// `Pinned(max_xmax)` if any bounded carrying version survives `horizon`,
    /// or `Dead` if no snapshot at or after `horizon` can observe it.
    fn label_posting_fate(&self, id: NodeId, lid: LabelId, horizon: u64) -> PostingFate {
        let Some(vers) = self.nodes.get(&id) else {
            return PostingFate::Dead;
        };
        let posts = |live: &LiveNode| {
            self.label_buckets(live.label_ids(&self.interner))
                .contains(&lid)
        };
        if vers.live().is_some_and(|v| posts(v.live)) {
            return PostingFate::Live;
        }
        match vers
            .iter()
            .filter(|v| v.xmax != 0 && !v.dead_at(horizon) && posts(v.live))
            .map(|v| v.xmax)
            .max()
        {
            Some(unlock_ts) => PostingFate::Pinned(unlock_ts),
            None => PostingFate::Dead,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redo::RedoOp;
    use std::collections::BTreeMap;

    #[test]
    fn deferred_suspects_cap_bounds_growth_and_updates_existing_entries() {
        let g = Graph::default();
        let lid = g.interner.intern_label("L");
        let mut deferred = DeferredSuspects::with_cap(2);
        deferred.insert(lid, 10, 5);
        deferred.insert(lid, 11, 5);
        deferred.insert(lid, 12, 5);
        assert_eq!(deferred.position.len(), 2);
        assert!(!deferred.position.contains_key(&(lid, 12)));

        deferred.insert(lid, 10, 9);
        assert_eq!(deferred.position.len(), 2);
        assert!(deferred.entries.contains(&(5, lid, 11)));
        assert!(deferred.entries.contains(&(9, lid, 10)));

        let mut ready = FxHashMap::default();
        deferred.pop_ready(5, &mut ready);
        assert_eq!(ready[&lid].len(), 1);
        assert!(ready[&lid].contains(&11));
        assert_eq!(deferred.position.len(), 1);
    }

    #[test]
    fn deferred_label_suspects_wait_for_unlock_horizon_without_duplication() {
        let g = Graph::default();
        let create_ops: Vec<RedoOp> = (0..5)
            .map(|id| RedoOp::create_node(id, vec!["S".into(), "Open".into()], BTreeMap::new()))
            .collect();
        g.apply_redo(create_ops, 1).unwrap();
        let open = g.label_id("Open").unwrap();
        assert_eq!(g.label_count_by_id(open), 5);

        let pin = g.pin_now().unwrap();
        assert_eq!(pin.ts(), 1);

        let remove_ops: Vec<RedoOp> = (0..5)
            .map(|id| RedoOp::remove_labels(id, vec!["Open".into()]))
            .collect();
        g.apply_redo(remove_ops, 2).unwrap();
        assert_eq!(g.label_count_by_id(open), 5);
        {
            let suspects = g.indexes.label_suspects.lock().unwrap();
            assert!(suspects.pending.is_empty());
            assert_eq!(suspects.deferred.entries.len(), 5);
            assert_eq!(suspects.deferred.position.len(), 5);
            assert!(suspects.deferred.entries.iter().all(|&(ts, _, _)| ts == 2));
        }

        g.apply_redo(
            vec![RedoOp::create_node(10, vec!["T".into()], BTreeMap::new())],
            3,
        )
        .unwrap();
        {
            let mut suspects = g.indexes.label_suspects.lock().unwrap();
            assert!(suspects.take_ready(1).is_empty());
            assert_eq!(suspects.deferred.entries.len(), 5);
            assert_eq!(suspects.deferred.position.len(), 5);
        }

        g.apply_redo(vec![RedoOp::add_labels(0, vec!["Open".into()])], 4)
            .unwrap();
        g.apply_redo(vec![RedoOp::remove_labels(0, vec!["Open".into()])], 5)
            .unwrap();
        {
            let suspects = g.indexes.label_suspects.lock().unwrap();
            assert_eq!(suspects.deferred.position.len(), 5);
            assert_eq!(suspects.deferred.entries.len(), 5);
            assert!(suspects.deferred.entries.contains(&(5, open, 0)));
            assert!(!suspects.deferred.entries.contains(&(2, open, 0)));
        }

        g.pin_slots.advance(pin.handle(), 2).unwrap();
        g.apply_redo(
            vec![RedoOp::create_node(11, vec!["T".into()], BTreeMap::new())],
            6,
        )
        .unwrap();
        assert_eq!(g.label_count_by_id(open), 1);
        {
            let suspects = g.indexes.label_suspects.lock().unwrap();
            assert_eq!(suspects.deferred.entries.len(), 1);
            assert!(suspects.deferred.entries.contains(&(5, open, 0)));
            assert_eq!(suspects.deferred.position.len(), 1);
        }

        drop(pin);
        g.apply_redo(
            vec![RedoOp::create_node(12, vec!["T".into()], BTreeMap::new())],
            7,
        )
        .unwrap();
        assert_eq!(g.label_count_by_id(open), 0);
        {
            let suspects = g.indexes.label_suspects.lock().unwrap();
            assert!(suspects.is_empty());
            assert!(suspects.deferred.position.is_empty());
        }
    }

    #[test]
    fn apply_redo_preflighted_reclaims_unpinned_postings_immediately() {
        let g = Graph::default();
        let create_ops: Vec<RedoOp> = (0..4)
            .map(|id| RedoOp::create_node(id, vec!["Open".into()], BTreeMap::new()))
            .collect();
        g.apply_redo(create_ops, 1).unwrap();
        let open = g.label_id("Open").unwrap();

        let batch_pin = g.pin_now().unwrap();
        let remove_ops: Vec<RedoOp> = (0..4)
            .map(|id| RedoOp::remove_labels(id, vec!["Open".into()]))
            .collect();
        g.apply_redo_preflighted(remove_ops, 2, Some(batch_pin.handle()))
            .unwrap();
        assert!(g.snapshot_pinned());
        assert_eq!(g.gc_horizon(), 2);
        assert_eq!(g.label_count_by_id(open), 0);

        let other_pin = g.pin_now().unwrap();
        g.apply_redo_preflighted(
            vec![RedoOp::add_labels(0, vec!["Open".into()])],
            3,
            Some(batch_pin.handle()),
        )
        .unwrap();
        assert_eq!(g.label_count_by_id(open), 1);
        g.apply_redo_preflighted(
            vec![RedoOp::remove_labels(0, vec!["Open".into()])],
            4,
            Some(batch_pin.handle()),
        )
        .unwrap();
        assert_eq!(g.gc_horizon(), 2);
        assert_eq!(g.label_count_by_id(open), 1);

        drop(other_pin);
        g.apply_redo_preflighted(
            vec![RedoOp::create_node(10, vec!["T".into()], BTreeMap::new())],
            5,
            Some(batch_pin.handle()),
        )
        .unwrap();
        assert_eq!(g.gc_horizon(), 5);
        assert_eq!(g.label_count_by_id(open), 0);
    }
}
