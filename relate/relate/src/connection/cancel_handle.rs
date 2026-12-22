//! The connection's cancel handle (ADR-0906): a clonable, `Send + Sync`
//! handle that ends the statement running on a connection from another
//! thread, without touching the connection or any lock around it.

use std::sync::{Arc, Mutex, MutexGuard};

use relate_core::CancelToken;

/// The slot a connection and every [`CancelHandle`] clone share: the token
/// of the statement running now, if any.
#[derive(Debug, Clone, Default)]
pub(crate) struct CancelSlot(Arc<Mutex<Option<CancelToken>>>);

impl CancelSlot {
    /// The slot's guard. The lock is held only for an install, a restore or
    /// the cancel's single atomic store, never across statement work, and no
    /// code runs under it that can panic, so a poisoned lock cannot happen;
    /// it is recovered rather than propagated all the same.
    fn lock(&self) -> MutexGuard<'_, Option<CancelToken>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Install `token` as the running statement's, until the guard drops.
    /// A guard restores what it replaced, so a statement nested inside
    /// another (a commit's re-check inside a write batch) hands the outer
    /// token back instead of leaving the slot empty.
    pub(crate) fn arm(&self, token: &CancelToken) -> Armed {
        let previous = self.lock().replace(token.clone());
        Armed {
            slot: self.clone(),
            previous,
        }
    }
}

/// The statement's hold on the slot; dropping it settles the statement.
#[must_use = "dropping it clears the cancel slot; hold it for the statement"]
#[derive(Debug)]
pub(crate) struct Armed {
    slot: CancelSlot,
    previous: Option<CancelToken>,
}

impl Drop for Armed {
    fn drop(&mut self) {
        *self.slot.lock() = self.previous.take();
    }
}

/// Ends the statement running on one connection, from any thread
/// (ADR-0906).
///
/// Obtained from [`crate::Connection::cancel_handle`]. A handle holds a
/// slot shared with its connection, not the connection: [`Self::cancel`]
/// never takes the connection or waits for the statement it stops, and a
/// handle may outlive its connection, where it cancels nothing.
///
/// ```
/// use relate::Database;
///
/// let db = Database::open(":memory:").unwrap();
/// let mut conn = db.connect().unwrap();
/// let handle = conn.cancel_handle();
/// // Between statements a cancel does nothing: it is not remembered.
/// handle.cancel();
/// assert_eq!(conn.query("RETURN 1 AS one").unwrap().rows.len(), 1);
/// ```
#[derive(Debug, Clone)]
pub struct CancelHandle {
    slot: CancelSlot,
}

impl CancelHandle {
    pub(crate) fn new(slot: CancelSlot) -> Self {
        Self { slot }
    }

    /// End the statement running on the connection at its next poll, with
    /// [`crate::Error::Cancelled`] (never a timeout). With no statement
    /// running it does nothing: a cancel is neither queued nor sticky, so a
    /// late one can never abort the next statement. The caller learns the
    /// outcome from the statement's own result — a statement that finished
    /// first answers its own result, never an error.
    pub fn cancel(&self) {
        // Cancelled under the slot's lock: the statement clears the slot
        // under the same lock when it settles, so a cancel can only ever
        // reach a statement that is still running. The cancel is one
        // atomic store.
        if let Some(token) = self.slot.lock().as_ref() {
            token.cancel();
        }
    }
}

/// The two guard-shaped sources armed for one statement: the deadline
/// (ADR-0692) and the cancel handle's slot (ADR-0906). The host's cancel
/// flag (ADR-0870, wasm32) needs no guard — `arm_cancel_signal` installs it
/// on the token for good. Hold it for the statement; dropping it disarms
/// both.
#[must_use = "dropping it disarms the statement deadline and clears the cancel slot; hold it for the statement"]
#[derive(Debug)]
pub(crate) struct PolledSources {
    _deadline: relate_core::deadline::Armed,
    _slot: Option<Armed>,
}

impl PolledSources {
    pub(super) fn new(deadline: relate_core::deadline::Armed, slot: Option<Armed>) -> Self {
        Self {
            _deadline: deadline,
            _slot: slot,
        }
    }
}

/// The connection's active external cancellation sources — one specification
/// shared by arming and idle-token reuse so a new source lands in one place.
pub(super) struct PolledSourceSpec<'a> {
    pub(super) timeout: Option<std::time::Duration>,
    pub(super) cancel_slot: Option<&'a CancelSlot>,
    #[cfg(target_arch = "wasm32")]
    pub(super) cancel_signal: Option<&'a relate_core::CancelSignal>,
}

impl PolledSourceSpec<'_> {
    pub(super) fn is_empty(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        let has_signal = self.cancel_signal.is_some();
        #[cfg(not(target_arch = "wasm32"))]
        let has_signal = false;
        self.timeout.is_none() && self.cancel_slot.is_none() && !has_signal
    }

    pub(super) fn arm(self, token: &CancelToken) -> PolledSources {
        #[cfg(target_arch = "wasm32")]
        if let Some(signal) = self.cancel_signal {
            token.install_signal(signal.clone());
        }
        PolledSources::new(
            relate_core::deadline::arm(token, self.timeout),
            self.cancel_slot.map(|s| s.arm(token)),
        )
    }
}
