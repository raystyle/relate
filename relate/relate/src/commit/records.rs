//! Shared vocabulary for the group-commit pipeline (`commit/preflight.rs`,
//! `commit/group.rs`, `commit/admission.rs`, `commit.rs`): `CommitSlot`,
//! `CommitWaiter`, `Accepted`, `Admitted`, `Waiters`, `encode_for_append`,
//! and the canonical `fail_waiters` drain helper.

use std::sync::{Arc, Condvar, Mutex, PoisonError};

use relate_core::tokens::WorkspaceCharge;
use relate_executor::{PinHandle, RedoOp};
use relate_storage::EncodedOps;
use web_time::Instant;

use crate::commit_timing::CommitTiming;
use crate::{Error, Result, Shared};

/// Encode `ops` once on the caller's thread, charging the growing buffer to
/// this thread's workspace off the serial group path (ADR-0094, ADR-0558).
pub(super) fn encode_for_append(
    shared: &Shared,
    ops: &[RedoOp],
) -> Result<(EncodedOps, WorkspaceCharge)> {
    let mut wal_workspace = WorkspaceCharge::empty();
    let encoded = EncodedOps::encode(ops, &mut wal_workspace, shared.resolved.wal_payload_limit)?;
    Ok((encoded, wal_workspace))
}

pub(crate) struct CommitSlot {
    pub(super) snapshot_ts: u64,
    pub(super) txn_id: u64,
    pub(super) ops: Vec<RedoOp>,
    /// The ops' one JSON encoding, made at admission on the caller's thread.
    pub(super) encoded: EncodedOps,
    pub(super) timing: CommitTiming,
    pub(super) pin: Option<PinHandle>,
    pub(super) enqueued: Instant,
    pub(super) waiter: Arc<CommitWaiter>,
}

#[cfg(test)]
impl CommitSlot {
    /// A slot with no timing facts whose ops are encoded here, as
    /// admission does.
    pub(super) fn for_test(
        ops: Vec<RedoOp>,
        txn_id: u64,
        snapshot_ts: u64,
        waiter: Arc<CommitWaiter>,
    ) -> Self {
        Self {
            snapshot_ts,
            txn_id,
            encoded: EncodedOps::encode_unmetered(&ops, Error::WAL_PAYLOAD_CAP_BYTES)
                .expect("test ops encode"),
            ops,
            timing: CommitTiming::default(),
            pin: None,
            enqueued: Instant::now(),
            waiter,
        }
    }
}

pub(crate) struct CommitWaiter {
    /// The slot's outcome: on success the commit timestamp the group
    /// assigned it, so the caller rebases onto *its own* commit rather
    /// than re-reading a live clock a foreign commit may have advanced.
    result: Mutex<Option<Result<u64>>>,
    cv: Condvar,
}

impl CommitWaiter {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(None),
            cv: Condvar::new(),
        })
    }

    pub(super) fn complete(&self, r: Result<u64>) {
        let mut g = self.result.lock().unwrap_or_else(PoisonError::into_inner);
        *g = Some(r);
        self.cv.notify_one();
    }

    pub(super) fn wait(&self) -> Result<u64> {
        let mut g = self.result.lock().unwrap_or_else(PoisonError::into_inner);
        while g.is_none() {
            g = self.cv.wait(g).unwrap_or_else(PoisonError::into_inner);
        }
        g.clone()
            .expect("commit waiter result set after condvar wake")
    }

    #[cfg(test)]
    pub(super) fn is_completed(&self) -> bool {
        self.result
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }
}

/// Complete every waiter in `waiters` with `error` — the one drain loop shared
/// by [`Waiters::fail_all`], [`Waiters::drop`], and the leader's residual
/// queue failure tail.
pub(super) fn fail_waiters(waiters: impl IntoIterator<Item = Arc<CommitWaiter>>, error: &Error) {
    for waiter in waiters {
        waiter.complete(Err(error.clone()));
    }
}

/// A record accepted into a commit batch: the redo to append/apply, the
/// commit timestamp assigned at admission, and the timing fields recorded by
/// the group path. `apply_redo` consumes `ops`; the rest stay readable on the
/// error path. The ops' encoding travels beside it in [`Admitted`], so the
/// append takes it by move and this record never holds a moved-out slot.
pub(super) struct Accepted {
    pub(super) ops: Vec<RedoOp>,
    pub(super) commit_ts: u64,
    pub(super) timing: CommitTiming,
    pub(super) pin: Option<PinHandle>,
}

/// An [`Accepted`] record with the one encoding its append consumes.
pub(super) struct Admitted {
    pub(super) record: Accepted,
    pub(super) encoded: EncodedOps,
}

impl Admitted {
    /// A single replicated record: no group-commit timing fields.
    pub(super) fn replicated(ops: Vec<RedoOp>, encoded: EncodedOps, commit_ts: u64) -> Self {
        Self {
            record: Accepted {
                ops,
                commit_ts,
                timing: CommitTiming::default(),
                pin: None,
            },
            encoded,
        }
    }
}

const WAITERS_ONCE_MSG: &str = "each slot is accepted or rejected exactly once";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum WaiterSlot<W = Arc<CommitWaiter>> {
    Pending(W),
    Accepted { waiter: W, commit_ts: u64 },
    Completed,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WaiterCompletion<W> {
    Accepted { waiter: W, commit_ts: u64 },
    Unadmitted(W),
    AlreadyCompleted,
}

impl<W> WaiterSlot<W> {
    pub(crate) fn try_accept(&mut self, commit_ts: u64) -> bool {
        match std::mem::replace(self, Self::Completed) {
            Self::Pending(waiter) => {
                *self = Self::Accepted { waiter, commit_ts };
                true
            }
            other @ (Self::Accepted { .. } | Self::Completed) => {
                *self = other;
                false
            }
        }
    }

    pub(crate) fn try_reject(&mut self) -> Option<W> {
        match std::mem::replace(self, Self::Completed) {
            Self::Pending(waiter) => Some(waiter),
            other @ (Self::Accepted { .. } | Self::Completed) => {
                *self = other;
                None
            }
        }
    }

    pub(crate) fn take_for_fail(&mut self) -> Option<W> {
        match std::mem::replace(self, Self::Completed) {
            Self::Pending(waiter) | Self::Accepted { waiter, .. } => Some(waiter),
            Self::Completed => None,
        }
    }

    pub(crate) fn take_for_complete_ok(&mut self) -> WaiterCompletion<W> {
        match std::mem::replace(self, Self::Completed) {
            Self::Accepted { waiter, commit_ts } => {
                WaiterCompletion::Accepted { waiter, commit_ts }
            }
            Self::Pending(waiter) => WaiterCompletion::Unadmitted(waiter),
            Self::Completed => WaiterCompletion::AlreadyCompleted,
        }
    }
}

/// Owns the waiters of one group flush. Every slot is addressed by its batch
/// position: `accept` records its assigned commit timestamp, `reject` takes
/// and completes it immediately, `complete_ok` / `fail_all` drain the
/// remaining waiters, and `Drop` fails any uncompleted waiters on unwind.
pub(super) struct Waiters {
    slots: Vec<WaiterSlot>,
}

impl Waiters {
    pub(super) fn new(batch: &[CommitSlot]) -> Self {
        Self {
            slots: batch
                .iter()
                .map(|slot| WaiterSlot::Pending(Arc::clone(&slot.waiter)))
                .collect(),
        }
    }

    /// Record the assigned commit timestamp on an admitted waiter.
    pub(super) fn accept(&mut self, index: usize, commit_ts: u64) {
        assert!(
            self.slots[index].try_accept(commit_ts),
            "{WAITERS_ONCE_MSG}"
        );
    }

    /// Complete a pre-acceptance rejection (conflict / capacity) immediately
    /// and clear its slot so later completion/Drop never completes it twice.
    pub(super) fn reject(&mut self, index: usize, error: Error) {
        let waiter = self.slots[index].try_reject().expect(WAITERS_ONCE_MSG);
        waiter.complete(Err(error));
    }

    /// Complete every still-pending waiter with the flush's failure error.
    pub(super) fn fail_all(&mut self, error: &Error) {
        fail_waiters(
            self.slots.iter_mut().filter_map(WaiterSlot::take_for_fail),
            error,
        );
    }

    /// Complete every admitted waiter with the commit timestamp recorded at
    /// admission. A still-pending waiter missing its timestamp was never
    /// admitted — fail it loudly rather than acknowledge.
    pub(super) fn complete_ok(&mut self) {
        for slot in &mut self.slots {
            match slot.take_for_complete_ok() {
                WaiterCompletion::Accepted { waiter, commit_ts } => waiter.complete(Ok(commit_ts)),
                WaiterCompletion::Unadmitted(waiter) => waiter.complete(Err(Error::internal(
                    "committed slot missing its assigned commit timestamp",
                ))),
                WaiterCompletion::AlreadyCompleted => {}
            }
        }
    }
}

impl Drop for Waiters {
    fn drop(&mut self) {
        self.fail_all(&Error::internal("commit group dropped without a result"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiter_slot_transitions_are_monotonic() {
        let mut slot = WaiterSlot::Pending(1u8);
        assert!(slot.try_accept(42));
        assert_eq!(
            slot,
            WaiterSlot::Accepted {
                waiter: 1,
                commit_ts: 42
            }
        );
        assert!(!slot.try_accept(43));
        assert_eq!(slot.try_reject(), None);
        assert_eq!(
            slot.take_for_complete_ok(),
            WaiterCompletion::Accepted {
                waiter: 1,
                commit_ts: 42
            }
        );
        assert_eq!(slot, WaiterSlot::Completed);
        assert_eq!(
            slot.take_for_complete_ok(),
            WaiterCompletion::AlreadyCompleted
        );
        assert_eq!(slot.take_for_fail(), None);

        let mut rejected = WaiterSlot::Pending(2u8);
        assert_eq!(rejected.try_reject(), Some(2));
        assert_eq!(rejected, WaiterSlot::Completed);
        assert!(!rejected.try_accept(99));
        assert_eq!(rejected.try_reject(), None);

        let mut unadmitted = WaiterSlot::Pending(3u8);
        assert_eq!(
            unadmitted.take_for_complete_ok(),
            WaiterCompletion::Unadmitted(3)
        );
        assert_eq!(unadmitted, WaiterSlot::Completed);
    }
}
