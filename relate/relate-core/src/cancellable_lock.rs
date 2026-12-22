//! A lock whose waiter stops on its cancellation (ADR-0111): the one
//! wait a commit queued behind another holder takes, so a statement's
//! cancellation and its deadline (ADR-0692) reach a commit that has not
//! started its own work yet. A guard is generic over how it holds the
//! lock — borrowed, or owned through an `Arc` so a held lock can cross
//! to the thread that finishes the work.

use std::borrow::Borrow;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::{check_cancelled, CancelToken, Error, Result};

/// How long a cancellable waiter sleeps between cancellation polls.
const POLL: Duration = Duration::from_millis(20);

/// What a panic while the lock is held leaves behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnPanic {
    /// The guard's drop releases the lock as on any exit: the holder's
    /// work left nothing the next holder could misread.
    Release,
    /// The lock refuses every later acquire: the holder's work may be
    /// half done, and only a recovery outside the lock may finish it.
    Poison,
}

impl OnPanic {
    fn poisons(self, panicking: bool, taken_unwinding: bool) -> bool {
        matches!(self, Self::Poison) && panicking && !taken_unwinding
    }
}

/// A mutual-exclusion lock with no protected value, whose acquire polls
/// a [`CancelToken`] while it waits.
#[derive(Debug)]
pub struct CancellableLock {
    state: Mutex<LockState>,
    freed: Condvar,
    on_panic: OnPanic,
    #[cfg(test)]
    waiters: std::sync::atomic::AtomicUsize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
enum LockState {
    #[default]
    Free,
    Held,
    Poisoned,
}

impl LockState {
    fn acquire(&mut self) {
        match *self {
            Self::Free => *self = Self::Held,
            Self::Held | Self::Poisoned => {
                unreachable!("acquire called on non-Free LockState: {self:?}")
            }
        }
    }

    fn release(&mut self, poison: bool) {
        match *self {
            Self::Held => {
                *self = if poison { Self::Poisoned } else { Self::Free };
            }
            Self::Free | Self::Poisoned => {
                unreachable!("release called on non-Held LockState: {self:?}")
            }
        }
    }

    fn is_held(self) -> bool {
        matches!(self, Self::Held)
    }
}

/// A held [`CancellableLock`], released on drop.
#[derive(Debug)]
pub struct CancellableGuard<L: Borrow<CancellableLock>> {
    lock: L,
    /// Whether the guard was taken while its thread was already
    /// unwinding (a drop-time cleanup): only a panic that starts while
    /// the lock is held poisons it.
    taken_unwinding: bool,
}

impl CancellableLock {
    pub fn new(on_panic: OnPanic) -> Self {
        Self {
            state: Mutex::default(),
            freed: Condvar::new(),
            on_panic,
            #[cfg(test)]
            waiters: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    #[cfg(test)]
    fn parked_waiters(&self) -> usize {
        self.waiters.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The lock's state. Poison or not, every writer replaces the state
    /// whole under the mutex, so a panic elsewhere never tears it: the
    /// lock's own poisoning is [`LockState::Poisoned`], set by policy.
    fn state(&self) -> MutexGuard<'_, LockState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Acquire `lock`. With `cancel` the wait polls it between short
    /// slices and checks it once more before taking the lock, so a waiter
    /// whose statement was cancelled or timed out stops instead of
    /// starting late; without one the wait blocks. A lock a panicking
    /// holder poisoned ([`OnPanic::Poison`]) refuses.
    pub fn acquire<L: Borrow<Self>>(
        lock: L,
        cancel: Option<&CancelToken>,
    ) -> Result<CancellableGuard<L>> {
        let this = lock.borrow();
        let mut state = this.state();
        loop {
            match *state {
                LockState::Poisoned => {
                    return Err(Error::internal(
                        "a lock holder panicked and left the lock poisoned",
                    ));
                }
                LockState::Free => {
                    check_cancelled(cancel)?;
                    state.acquire();
                    break;
                }
                LockState::Held => {
                    check_cancelled(cancel)?;
                    #[cfg(test)]
                    this.waiters
                        .fetch_add(1, std::sync::atomic::Ordering::Release);
                    state = match cancel {
                        Some(_) => {
                            this.freed
                                .wait_timeout(state, POLL)
                                .unwrap_or_else(PoisonError::into_inner)
                                .0
                        }
                        None => this
                            .freed
                            .wait(state)
                            .unwrap_or_else(PoisonError::into_inner),
                    };
                    #[cfg(test)]
                    this.waiters
                        .fetch_sub(1, std::sync::atomic::Ordering::Release);
                }
            }
        }
        drop(state);
        Ok(CancellableGuard {
            lock,
            taken_unwinding: std::thread::panicking(),
        })
    }

    /// Whether the lock is held.
    pub fn is_held(&self) -> bool {
        self.state().is_held()
    }
}

impl<L: Borrow<CancellableLock>> Drop for CancellableGuard<L> {
    fn drop(&mut self) {
        let lock = self.lock.borrow();
        let poison = lock
            .on_panic
            .poisons(std::thread::panicking(), self.taken_unwinding);
        let mut state = lock.state();
        state.release(poison);
        drop(state);
        // Every waiter wakes and re-checks: a waiter woken alone could be
        // one whose cancellation then returns it without the lock, and the
        // wakeup would be lost to a waiter that blocks without a token.
        lock.freed.notify_all();
    }
}

#[cfg(test)]
#[path = "cancellable_lock_tests.rs"]
mod tests;
