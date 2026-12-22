//! Background worker slot and lifecycle helpers shared across `open`,
//! `Shared`, and `Database::promote` / `demote` (ADR-0440).

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::checkpoint::{spawn_checkpoint_timer, spawn_durability_timer};
use crate::follow;
use crate::{DurabilityMode, Result, Shared, ThreadStop};

/// One named background worker's stop signal and join handle, together so a
/// caller can never hold one without the other (ADR-0440): [`crate::Database::demote`]
/// and [`Shared::stop_background`] signal-then-join through the same pair,
/// and [`crate::Database::promote`] / open-time spawn install both atomically.
pub(crate) struct BgWorker {
    name: &'static str,
    slot: Mutex<Option<(Arc<ThreadStop>, JoinHandle<()>)>>,
}

impl BgWorker {
    pub(crate) fn new(name: &'static str) -> Self {
        Self {
            name,
            slot: Mutex::new(None),
        }
    }

    /// The one lock policy for this slot: recover poison, because a panic can
    /// only occur inside `spawn` before the single `*slot = Some(...)` store,
    /// leaving the slot state intact.
    fn slot(&self) -> MutexGuard<'_, Option<(Arc<ThreadStop>, JoinHandle<()>)>> {
        self.slot.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Install a worker if none is currently running, running `spawn` with a
    /// fresh stop token while the slot lock is held.
    fn start_if_empty(
        &self,
        spawn: impl FnOnce(Arc<ThreadStop>) -> Result<Option<JoinHandle<()>>>,
    ) -> Result<()> {
        let mut slot = self.slot();
        if slot.is_some() {
            return Ok(());
        }
        let stop = Arc::new(ThreadStop::new());
        if let Some(handle) = spawn(Arc::clone(&stop))? {
            *slot = Some((stop, handle));
        }
        Ok(())
    }

    /// Signal the worker's stop flag if a thread is currently installed.
    /// Called by [`Shared::signal_background`] and [`Shared::poison`].
    pub(crate) fn signal(&self) {
        if let Some((stop, _)) = self.slot().as_ref() {
            stop.signal();
        }
    }

    /// Signal then join the worker installed in this slot, clearing it.
    /// No-op when nothing is installed. Returns an internal error if the
    /// worker thread panicked. `Database::drop` / [`Shared::stop_background`]
    /// join only the checkpoint and durability timers (never the follow
    /// thread, because a paused follow test gate would stall `drop`);
    /// [`crate::Database::promote`] is the one caller that joins the follow
    /// thread here.
    pub(crate) fn stop_and_join(&self) -> Result<()> {
        let Some((stop, handle)) = self.slot().take() else {
            return Ok(());
        };
        stop.signal();
        join_worker(handle, self.name)
    }
}

/// Join a background worker handle, surfacing a thread panic as a typed
/// internal error.
pub(crate) fn join_worker(handle: JoinHandle<()>, name: &'static str) -> Result<()> {
    handle
        .join()
        .map_err(|_| crate::Error::internal(format!("background worker '{name}' panicked")))
}

/// Start the writer's background timers (checkpoint + every-second durability)
/// if this handle is writable and not `:memory:`. Attempts both independent
/// policy timers and returns `checkpoint.and(durability)` so a failure in the
/// first still tries the second. Shared by open, [`crate::Database::promote`],
/// and failed-`demote` recovery.
pub(crate) fn start_writer_timers(shared: &Arc<Shared>) -> Result<()> {
    if !shared.write_role.is_writer() || shared.store.wal_is_memory() {
        return Ok(());
    }
    let checkpoint = if shared.resolved.checkpoint_interval != Duration::ZERO {
        shared.timer.start_if_empty(|stop| {
            spawn_checkpoint_timer(
                Arc::downgrade(shared),
                stop,
                shared.resolved.checkpoint_interval,
            )
        })
    } else {
        Ok(())
    };
    let durability = if shared.resolved.durability_mode == DurabilityMode::EverySecond {
        shared.durability_timer.start_if_empty(|stop| {
            spawn_durability_timer(Arc::downgrade(shared), stop, Duration::from_secs(1))
        })
    } else {
        Ok(())
    };
    checkpoint.and(durability)
}

/// Start the follow thread when this handle should tail the WAL and is not
/// the writer. True at open for a follower, and true again after
/// [`crate::Database::demote`] for either a follower or a writable open. A
/// fixed read-only open never follows.
pub(crate) fn start_follow_thread(shared: &Arc<Shared>) -> Result<()> {
    if shared.write_role.is_writer() || shared.resolved.mode.is_fixed_read_only() {
        return Ok(());
    }
    shared
        .follow_ctl
        .start_if_empty(|stop| follow::spawn(Arc::downgrade(shared), stop).map(Some))
}
