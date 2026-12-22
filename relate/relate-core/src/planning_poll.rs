//! The planning-side cancellation poll: the statement's [`CancelToken`]
//! reaches the clause-tree walks that parse, lowering, binding and planning
//! run, so a deadline or a host cancel ends a statement whose planning is
//! expensive, not only one whose execution is.
//!
//! The token is **ambient on the worker thread**, armed by
//! [`arm_planning_poll`] for the duration of one statement's planning and
//! restored when the guard drops. A walk asks [`planning_pruned`] once per
//! visited body: after the token is cancelled the answer latches `true`, and
//! the walk returns without descending, so the remaining work of a
//! superlinear recursion collapses to one cheap return per open frame. A
//! pruned walk's result is incomplete **by design and is never consumed**:
//! [`check_planning`] runs at the stage boundary right after and returns the
//! typed cancellation error first.

use std::cell::RefCell;

use crate::CancelToken;

/// Visits between two reads of the token: the poll is a counter bump on the
/// other visits.
const STRIDE: u32 = 64;

/// The thread's planning poll, an explicit three-state machine: nothing
/// armed, a token being polled, or the token observed cancelled.
enum PlanningPoll {
    Unarmed,
    Armed { token: CancelToken, visits: u32 },
    Tripped(CancelToken),
}

thread_local! {
    static POLL: RefCell<PlanningPoll> = const { RefCell::new(PlanningPoll::Unarmed) };
}

/// Restores the previous poll state on drop, so a nested arm (a statement
/// planned inside another's planning) unwinds to the outer token.
#[must_use = "the poll is disarmed when the guard drops"]
pub struct PlanningPollGuard {
    previous: PlanningPoll,
    /// The state is per thread: the guard must drop on the thread that armed it.
    _not_send: std::marker::PhantomData<*const ()>,
}

impl Drop for PlanningPollGuard {
    fn drop(&mut self) {
        let previous = std::mem::replace(&mut self.previous, PlanningPoll::Unarmed);
        POLL.with(|poll| *poll.borrow_mut() = previous);
    }
}

/// Arm `token` as this thread's planning poll until the guard drops.
pub fn arm_planning_poll(token: &CancelToken) -> PlanningPollGuard {
    let armed = PlanningPoll::Armed {
        token: token.clone(),
        visits: 0,
    };
    let previous = POLL.with(|poll| std::mem::replace(&mut *poll.borrow_mut(), armed));
    PlanningPollGuard {
        previous,
        _not_send: std::marker::PhantomData,
    }
}

/// Whether a clause-tree walk should stop descending: `false` while
/// nothing is armed or the statement runs; `true`, latched, once the armed
/// token is cancelled. Reads the token on every [`STRIDE`]th call.
pub fn planning_pruned() -> bool {
    POLL.with(|poll| {
        let mut poll = poll.borrow_mut();
        match &mut *poll {
            PlanningPoll::Unarmed => false,
            PlanningPoll::Tripped(_) => true,
            PlanningPoll::Armed { token, visits } => {
                *visits = visits.wrapping_add(1);
                if *visits % STRIDE != 0 || token.check().is_ok() {
                    return false;
                }
                let token = token.clone();
                *poll = PlanningPoll::Tripped(token);
                true
            }
        }
    })
}

/// The stage-boundary check: `Ok(())` while the statement runs, the typed
/// cancellation error once the armed token is cancelled or a walk pruned.
/// Always reads the token (no stride) — it runs a handful of times per
/// statement.
pub fn check_planning() -> crate::Result<()> {
    POLL.with(|poll| match &*poll.borrow() {
        PlanningPoll::Unarmed => Ok(()),
        PlanningPoll::Armed { token, .. } | PlanningPoll::Tripped(token) => token.check(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unarmed_never_prunes_and_never_errors() {
        for _ in 0..1000 {
            assert!(!planning_pruned());
        }
        assert!(check_planning().is_ok());
    }

    #[test]
    fn a_cancelled_token_prunes_within_one_stride_and_latches() {
        let token = CancelToken::new();
        let _guard = arm_planning_poll(&token);
        assert!(!planning_pruned());
        token.cancel();
        let first = (0..=STRIDE).position(|_| planning_pruned());
        assert!(first.is_some_and(|i| i < STRIDE as usize));
        assert!(planning_pruned());
        assert!(check_planning().is_err());
    }

    #[test]
    fn the_guard_restores_the_outer_state() {
        let outer = CancelToken::new();
        let inner = CancelToken::new();
        let _outer = arm_planning_poll(&outer);
        {
            let _inner = arm_planning_poll(&inner);
            inner.cancel();
            assert!(check_planning().is_err());
        }
        // Back on the outer poll, not on `Unarmed`: the outer token's
        // cancellation is seen.
        assert!(check_planning().is_ok());
        outer.cancel();
        assert!(check_planning().is_err());
        drop(_outer);
        assert!(check_planning().is_ok());
    }
}
