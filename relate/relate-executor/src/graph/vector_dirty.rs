//! The per-node write-tracking map of the vector companion (ADR-0424):
//! which carriers were written since the cache last reflected them, stamped
//! with the writes' commit-timestamp [`DirtySpan`]. The cache refreshes only
//! the dirty rows a reader's snapshot can see, and serves a reader only when
//! no such write is still unapplied.
//!
//! Lock order: the cache's own lock, then (briefly) this lock. The write
//! hooks take only this lock, while a `nodes` guard may be held, and no path
//! holds it while it takes any other lock.

use std::collections::HashMap;
use std::sync::Mutex;

use relate_core::NodeId;

use super::dirty_span::DirtySpan;

/// Carrier id → [`DirtySpan`] of writes that its cached vector row does not
/// reflect yet.
#[derive(Debug, Default)]
pub(super) struct DirtyWrites(Mutex<HashMap<NodeId, DirtySpan>>);

impl DirtyWrites {
    /// Whether a write the snapshot `ts` can see is still unapplied.
    pub(super) fn has_pending_at(&self, ts: u64) -> bool {
        self.0
            .lock()
            .expect("vector dirty lock poisoned")
            .values()
            .any(|span| span.has_pending_at(ts))
    }

    /// Remove and return the ids with a write `<= ts`; an id that also has
    /// a newer write stays, narrowed to start at `ts + 1`.
    pub(super) fn take_pending_at(&self, ts: u64) -> Vec<NodeId> {
        let mut dirty = self.0.lock().expect("vector dirty lock poisoned");
        let mut taken = Vec::new();
        dirty.retain(|&id, span| {
            if !span.has_pending_at(ts) {
                return true;
            }
            taken.push(id);
            match span.clear_up_to(ts) {
                Some(remaining) => {
                    *span = remaining;
                    true
                }
                None => false,
            }
        });
        taken
    }

    pub(super) fn note_write(&self, id: NodeId, ts: u64) {
        let mut dirty = self.0.lock().expect("vector dirty lock poisoned");
        dirty
            .entry(id)
            .and_modify(|span| span.note_write(ts))
            .or_insert_with(|| DirtySpan::single(ts));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cache drains only the writes its reader's snapshot can see, and a
    /// later write to the same carrier keeps the entry, narrowed to start
    /// after that snapshot.
    #[test]
    fn dirty_entries_drain_only_up_to_the_readers_snapshot() {
        let dirty = DirtyWrites::default();
        dirty.note_write(7, 5);
        dirty.note_write(7, 9);
        dirty.note_write(8, 12);
        assert!(!dirty.has_pending_at(4));
        assert!(dirty.has_pending_at(5));
        assert_eq!(dirty.take_pending_at(6), vec![7]);
        // 7's write at 9 is still pending, narrowed to start after 6.
        assert!(dirty.has_pending_at(7));
        let mut later = dirty.take_pending_at(12);
        later.sort_unstable();
        assert_eq!(later, vec![7, 8]);
        assert!(!dirty.has_pending_at(u64::MAX));
    }
}
