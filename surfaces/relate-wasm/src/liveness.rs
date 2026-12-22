//! The module's liveness (ADR-0982): one explicit state for "this WebAssembly
//! instance can still run Rust".
//!
//! A Rust panic on wasm32 aborts, and a stack overflow or an out-of-bounds
//! access traps: either way the instance's linear memory holds a half-run
//! call (a stuck borrow flag, an unreleased shadow stack), and every later
//! call is undefined. JavaScript sees the trap once; this module makes every
//! *later* call refuse with one typed message instead of running.
//!
//! ```text
//!   Live --enter--> InCall --guard dropped--> Live
//!   InCall --enter (the last call never returned)--> Dead(TrappedInCall)
//!   any    --panic hook--> Dead(Panicked)
//!   Dead   --enter--> refused, for the life of the instance
//! ```
//!
//! `InCall` surviving to the next `enter` is how a trap that runs no Rust
//! (a stack overflow, a memory fault) is told from a normal return: the
//! guard's drop never ran.

use std::cell::Cell;

/// What killed the instance, for the refusal's wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeadCause {
    /// A Rust panic ran the panic hook before the abort.
    Panicked,
    /// A call entered and never returned, and no panic ran: a stack
    /// overflow or another trap.
    TrappedInCall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Liveness {
    Live,
    InCall,
    Dead(DeadCause),
}

thread_local! {
    static LIVENESS: Cell<Liveness> = const { Cell::new(Liveness::Live) };
}

/// The refusal of every call into a dead instance: the typed reason and the
/// one remedy, in a message hosts and tests match by its stable prefix
/// [`DEAD_PREFIX`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dead(pub(crate) DeadCause);

/// The stable prefix of the refusal text.
pub(crate) const DEAD_PREFIX: &str = "engine poisoned";

/// The stable machine-readable code of the refusal: the `code` property of the
/// thrown `Error` and the `code` member of the refusal envelope.
pub(crate) const DEAD_CODE: &str = "ENGINE_POISONED";

impl Dead {
    pub(crate) fn message(self) -> String {
        let cause = match self.0 {
            DeadCause::Panicked => "a Rust panic",
            DeadCause::TrappedInCall => {
                "a call that never returned (a trap such as a stack overflow, or a re-entrant \
                 call from host code running inside the module)"
            }
        };
        format!(
            "{DEAD_PREFIX}: this module stopped after {cause} and cannot run again; \
             reload the module and reopen the database"
        )
    }
}

/// Marks one call in flight until dropped. Dropping it unbound disables the
/// latch, so it must be held for the whole call.
#[must_use = "bind the guard (`let _call = …`) for the whole call"]
pub(crate) struct CallGuard(());

impl Drop for CallGuard {
    fn drop(&mut self) {
        LIVENESS.with(|state| {
            if state.get() == Liveness::InCall {
                state.set(Liveness::Live);
            }
        });
    }
}

/// Refuse when the instance is dead, without marking a call in flight: the
/// one transition table, shared by [`enter`] and the constructors' check
/// (their async forms interleave with other calls at their `await`s, and
/// no synchronous call is in flight across an `await`). An `InCall` seen
/// here is a re-entrant call or a call that never returned, and latches
/// the module dead.
pub(crate) fn require_live() -> Result<(), Dead> {
    LIVENESS.with(|state| match state.get() {
        Liveness::Live => Ok(()),
        Liveness::InCall => {
            state.set(Liveness::Dead(DeadCause::TrappedInCall));
            Err(Dead(DeadCause::TrappedInCall))
        }
        Liveness::Dead(cause) => Err(Dead(cause)),
    })
}

/// Begin a call: [`require_live`], then mark the call in flight until the
/// guard drops.
pub(crate) fn enter() -> Result<CallGuard, Dead> {
    require_live()?;
    LIVENESS.with(|state| state.set(Liveness::InCall));
    Ok(CallGuard(()))
}

/// The panic hook's mark: a panic aborts, so the instance never runs again.
pub(crate) fn mark_panicked() {
    LIVENESS.with(|state| state.set(Liveness::Dead(DeadCause::Panicked)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset() {
        LIVENESS.with(|state| state.set(Liveness::Live));
    }

    #[test]
    fn a_returned_call_leaves_the_module_live() {
        reset();
        drop(enter().expect("live"));
        drop(enter().expect("still live"));
    }

    #[test]
    fn a_call_that_never_returned_kills_the_module_at_the_next_entry() {
        reset();
        std::mem::forget(enter().expect("live"));
        assert_eq!(enter().err(), Some(Dead(DeadCause::TrappedInCall)));
        // Dead stays dead, whatever the guard order.
        assert_eq!(enter().err(), Some(Dead(DeadCause::TrappedInCall)));
        assert!(require_live().is_err());
    }

    #[test]
    fn a_panic_kills_the_module_and_the_guard_cannot_revive_it() {
        reset();
        let guard = enter().expect("live");
        mark_panicked();
        drop(guard);
        assert_eq!(enter().err(), Some(Dead(DeadCause::Panicked)));
        assert_eq!(require_live().err(), Some(Dead(DeadCause::Panicked)));
    }

    #[test]
    fn the_refusal_names_the_cause_and_the_remedy() {
        let text = Dead(DeadCause::Panicked).message();
        assert!(text.starts_with(DEAD_PREFIX), "{text}");
        assert!(text.contains("reload the module and reopen the database"));
        assert!(Dead(DeadCause::TrappedInCall)
            .message()
            .contains("never returned"));
        // The code is the discriminator callers match on; it is not prose.
        assert_eq!(DEAD_CODE, "ENGINE_POISONED");
    }

    #[test]
    fn a_constructor_check_during_a_call_latches_dead() {
        reset();
        let call = enter().expect("live");
        assert!(require_live().is_err());
        // The guard's drop revives `InCall` to `Live` and cannot revive
        // `Dead`, so the state after it tells the two apart.
        drop(call);
        assert!(matches!(enter(), Err(Dead(DeadCause::TrappedInCall))));
    }

    #[test]
    fn a_constructor_check_does_not_mark_a_call_in_flight() {
        reset();
        require_live().expect("live");
        drop(enter().expect("the check left no call in flight"));
    }
}
