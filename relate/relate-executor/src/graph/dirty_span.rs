//! Shared commit-timestamp write-dirt span used by lazy graph-level caches
//! (ADR-0705 vector matrix, ADR-0424 vector companion, ADR-0781 fulltext
//! corpus cache).
//!
//! Writes arrive in commit order (single writer), so a cache refreshed at
//! snapshot `ts` reflects every write `<= ts`; any write `> ts` survives,
//! conservatively narrowed to start at `ts + 1`.

/// Inclusive `(oldest, newest)` commit-timestamp span of unapplied writes to
/// one cached carrier or slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirtySpan {
    oldest: u64,
    newest: u64,
}

impl DirtySpan {
    pub(super) fn single(ts: u64) -> Self {
        Self {
            oldest: ts,
            newest: ts,
        }
    }

    pub(super) fn has_pending_at(self, ts: u64) -> bool {
        self.oldest <= ts
    }

    pub(super) fn note_write(&mut self, ts: u64) {
        self.oldest = self.oldest.min(ts);
        self.newest = self.newest.max(ts);
    }

    /// Consume writes `<= ts`, returning the remaining span for writes `> ts`
    /// (narrowed to start at `ts + 1`) or `None` when `ts` covers the span.
    pub(super) fn clear_up_to(self, ts: u64) -> Option<Self> {
        if self.oldest > ts {
            Some(self)
        } else if self.newest > ts {
            Some(Self {
                oldest: ts.saturating_add(1),
                newest: self.newest,
            })
        } else {
            None
        }
    }
}
