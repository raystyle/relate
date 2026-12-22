use std::collections::BTreeMap;
use std::time::Duration;

use super::*;

#[test]
fn clones_share_the_flag() {
    let token = CancelToken::new();
    let clone = token.clone();
    assert!(!clone.is_cancelled());
    token.cancel();
    assert!(clone.is_cancelled());
    clone.cancel();
    assert!(token.is_cancelled());
}

/// A polled deadline cancels with the timeout cause once it passes,
/// and clearing it first leaves the statement running.
#[test]
fn a_polled_deadline_times_the_token_out() {
    let token = CancelToken::new();
    token.set_polled_deadline(20_000_000);
    assert!(token.check().is_ok());
    std::thread::sleep(Duration::from_millis(40));
    let mut polls = 0;
    while token.check().is_ok() {
        polls += 1;
        assert!(polls <= 2 * CLOCK_STRIDE, "deadline never observed");
    }
    assert!(token.timed_out());
    assert!(token.is_cancelled());

    let cleared = CancelToken::new();
    cleared.set_polled_deadline(0);
    cleared.clear_polled_deadline();
    for _ in 0..2 * CLOCK_STRIDE {
        assert!(cleared.check().is_ok());
    }
    assert!(!cleared.timed_out());
}

fn signalled() -> (CancelToken, Arc<std::sync::atomic::AtomicI32>) {
    let flag = Arc::new(std::sync::atomic::AtomicI32::new(0));
    let token = CancelToken::new();
    assert!(token.install_signal(CancelSignal(Arc::clone(&flag))));
    (token, flag)
}

/// A raised host flag cancels at the next strided read with no timeout
/// set (the clock stride never runs then), and an unraised one never does.
#[test]
fn a_raised_signal_cancels_without_any_deadline() {
    let (quiet, _flag) = signalled();
    for _ in 0..4 * SIGNAL_STRIDE {
        assert!(quiet.check().is_ok());
    }
    assert!(!quiet.is_cancelled());

    let (token, flag) = signalled();
    assert!(token.check().is_ok());
    flag.store(1, Ordering::Release);
    let mut polls = 0;
    while token.check().is_ok() {
        polls += 1;
        assert!(polls <= 2 * SIGNAL_STRIDE, "flag never observed");
    }
    assert!(token.is_cancelled());
    assert!(!token.timed_out());
}

/// Level-triggered: any non-zero value cancels, a flag raised before
/// the statement starts ends it at its first poll, and the engine never
/// writes the flag.
#[test]
fn the_signal_is_level_triggered_and_read_only() {
    let (token, flag) = signalled();
    flag.store(7, Ordering::Release);
    assert!(token.check().is_err());
    assert_eq!(flag.load(Ordering::Acquire), 7);
}

/// The first cause stands: an external cancel with a deadline armed
/// stays a plain cancellation when the deadline passes afterwards.
#[test]
fn an_external_cancel_keeps_its_cause_when_a_deadline_follows() {
    let (token, flag) = signalled();
    token.set_polled_deadline(20_000_000);
    flag.store(1, Ordering::Release);
    assert!(token.check().is_err());
    std::thread::sleep(Duration::from_millis(40));
    for _ in 0..2 * CLOCK_STRIDE {
        assert!(token.check().is_err());
    }
    assert!(!token.timed_out());
}

/// The optional-handle poll: no token never cancels, and a cancelled
/// token yields the typed error.
#[test]
fn the_optional_poll_reads_its_token() {
    assert!(check_cancelled(None).is_ok());
    let token = CancelToken::new();
    assert!(check_cancelled(Some(&token)).is_ok());
    token.cancel();
    assert_eq!(
        check_cancelled(Some(&token)).unwrap_err(),
        crate::Error::cancelled()
    );
}

#[test]
fn first_terminal_cause_wins_without_tearing() {
    let external_first = CancelToken::new();
    external_first.cancel();
    external_first.cancel_timed_out();
    assert!(external_first.is_cancelled());
    assert!(!external_first.timed_out());

    let timeout_first = CancelToken::new();
    timeout_first.cancel_timed_out();
    timeout_first.cancel();
    assert!(timeout_first.is_cancelled());
    assert!(timeout_first.timed_out());
}

#[test]
fn concurrent_cancel_and_timeout_never_expose_torn_or_flipped_state() {
    use std::sync::Barrier;

    for _ in 0..200 {
        let token = CancelToken::new();
        let barrier = Arc::new(Barrier::new(3));
        let t1 = token.clone();
        let b1 = Arc::clone(&barrier);
        let h1 = std::thread::spawn(move || {
            b1.wait();
            t1.cancel();
        });
        let t2 = token.clone();
        let b2 = Arc::clone(&barrier);
        let h2 = std::thread::spawn(move || {
            b2.wait();
            t2.cancel_timed_out();
        });
        barrier.wait();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut seen_terminal: Option<CancelState> = None;
        loop {
            let state = token.state.cancel_state();
            if state.is_cancelled() {
                if let Some(prev) = seen_terminal {
                    assert_eq!(prev, state);
                } else {
                    seen_terminal = Some(state);
                }
            }
            if h1.is_finished() && h2.is_finished() && seen_terminal.is_some() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "cancel threads did not finish in time"
            );
            std::thread::yield_now();
        }
        h1.join().unwrap();
        h2.join().unwrap();
        let final_state = token.state.cancel_state();
        assert!(final_state.is_cancelled());
        assert_eq!(token.timed_out(), final_state == CancelState::TimedOut);
        assert_eq!(seen_terminal, Some(final_state));
    }
}

#[test]
fn kla_cancel_state_machine_safety_reachability_and_liveness() {
    use kla::{Disabled, Explore, Fair, Machine, Property};

    const MAX_CALLS: u8 = 2;

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct CancelModel {
        state: CancelState,
        calls: BTreeMap<CancelCause, u8>,
    }

    impl CancelModel {
        fn count(&self, cause: CancelCause) -> u8 {
            self.calls.get(&cause).copied().unwrap_or(0)
        }
    }

    impl Machine for CancelModel {
        type Event = CancelCause;
        type Output = ();

        fn step(
            &mut self,
            cause: CancelCause,
            _out: &mut Vec<()>,
        ) -> std::result::Result<(), Disabled> {
            let count = self.count(cause);
            if count >= MAX_CALLS {
                return Err(Disabled);
            }
            self.calls.insert(cause, count + 1);
            let token_state = TokenState::with_state(self.state);
            token_state.transition(cause);
            self.state = token_state.cancel_state();
            Ok(())
        }

        fn invariant(&self) -> std::result::Result<(), &'static str> {
            if TokenState::with_state(self.state).cancel_state() != self.state {
                return Err("AtomicDiscriminantRoundtripBroken");
            }
            if (self.state == CancelState::Running) != self.calls.is_empty() {
                return Err("RunningStateCountMismatch");
            }
            Ok(())
        }
    }

    impl Explore for CancelModel {
        fn events(&self, out: &mut Vec<CancelCause>) {
            out.extend(CancelCause::ALL);
        }

        fn transition(
            &self,
            cause: &CancelCause,
            next: &Self,
            _out: &[()],
        ) -> std::result::Result<(), &'static str> {
            let expected = match self.state {
                CancelState::Running => CancelState::target(*cause),
                terminal @ (CancelState::Cancelled | CancelState::TimedOut) => terminal,
            };
            if next.state != expected {
                return Err("TransitionViolatedFirstCauseWins");
            }
            Ok(())
        }

        fn quiet(&self) -> std::result::Result<(), &'static str> {
            if CancelCause::ALL.iter().all(|&c| self.count(c) == MAX_CALLS)
                && self.state.is_cancelled()
            {
                Ok(())
            } else {
                Err("UnexpectedDeadlock")
            }
        }
    }

    impl Fair for CancelModel {
        type Class = CancelCause;

        fn fairness(&self, cause: &CancelCause) -> Option<CancelCause> {
            Some(*cause)
        }

        fn strong(_class: &CancelCause) -> bool {
            false
        }
    }

    let init = CancelModel {
        state: CancelState::Running,
        calls: BTreeMap::new(),
    };

    let stats = kla::checker(init.clone()).exact().check().unwrap();
    assert!(stats.distinct > 1);

    let external_won = kla::checker(init.clone())
        .exact()
        .find(|m, _| m.state == CancelState::Cancelled && m.count(CancelCause::TimedOut) > 0)
        .unwrap()
        .expect("external cancel winning over later timeout must be reachable");
    assert_eq!(external_won.events.len(), 2);

    let timeout_won = kla::checker(init.clone())
        .exact()
        .find(|m, _| m.state == CancelState::TimedOut && m.count(CancelCause::External) > 0)
        .unwrap()
        .expect("timeout winning over later external cancel must be reachable");
    assert_eq!(timeout_won.events.len(), 2);

    let properties = [
        Property::eventually("EventuallyCancelled", |m: &CancelModel| {
            m.state.is_cancelled()
        }),
        Property::settles("TerminalStateSettles", |m: &CancelModel| {
            m.state.is_cancelled()
        }),
        Property::steps_settle(
            "TerminalStateImmutable",
            |a: &CancelModel, b: &CancelModel| !a.state.is_cancelled() || a.state == b.state,
        ),
    ];
    kla::checker(init).exact().live(&properties).unwrap();
}

/// Memory guard fires inside `CancelToken::check()` and surfaces `Error::ResourceLimit`.
#[test]
fn memory_guard_fires_inside_cancel_check() {
    fn trip_guard() -> crate::Result<()> {
        Err(crate::Error::resource_limit(
            crate::Error::WASM_LINEAR_MEMORY_LIMIT,
            1024,
            false,
        ))
    }

    let token = CancelToken::new();
    assert!(token.check().is_ok());

    {
        let _handle = MemoryGuardHandle::install(trip_guard);
        let err = token.check().unwrap_err();
        match err {
            crate::Error::ResourceLimit {
                name,
                limit,
                retryable,
                ..
            } => {
                assert_eq!(name, crate::Error::WASM_LINEAR_MEMORY_LIMIT);
                assert_eq!(limit, 1024);
                assert!(!retryable);
            }
            other => panic!("expected ResourceLimit, got: {other:?}"),
        }
    }

    // Dropped handle restores previous guard (None)
    assert!(token.check().is_ok());
}

/// Nested memory guards restore the prior guard on `Drop` (including unwind).
#[test]
fn nested_memory_guards_restore_prior_guard_including_unwind() {
    fn outer_guard() -> crate::Result<()> {
        Err(crate::Error::resource_limit(
            crate::Error::CONCURRENT_LOGICAL_WORKSPACE_LIMIT,
            1,
            false,
        ))
    }
    fn inner_guard() -> crate::Result<()> {
        Err(crate::Error::resource_limit(
            crate::Error::WASM_LINEAR_MEMORY_LIMIT,
            2,
            false,
        ))
    }

    let token = CancelToken::new();
    {
        let _outer = MemoryGuardHandle::install(outer_guard);
        match token.check().unwrap_err() {
            crate::Error::ResourceLimit { name, limit, .. } => {
                assert_eq!(name, crate::Error::CONCURRENT_LOGICAL_WORKSPACE_LIMIT);
                assert_eq!(limit, 1);
            }
            other => panic!("expected outer limit, got: {other:?}"),
        }

        {
            let _inner = MemoryGuardHandle::install(inner_guard);
            match token.check().unwrap_err() {
                crate::Error::ResourceLimit { name, limit, .. } => {
                    assert_eq!(name, crate::Error::WASM_LINEAR_MEMORY_LIMIT);
                    assert_eq!(limit, 2);
                }
                other => panic!("expected inner limit, got: {other:?}"),
            }
        }

        // Restored to outer guard after inner drops
        match token.check().unwrap_err() {
            crate::Error::ResourceLimit { name, limit, .. } => {
                assert_eq!(name, crate::Error::CONCURRENT_LOGICAL_WORKSPACE_LIMIT);
                assert_eq!(limit, 1);
            }
            other => panic!("expected restored outer limit, got: {other:?}"),
        }

        // Catch unwind test: panicking with inner guard installed restores outer guard
        let _ = std::panic::catch_unwind(|| {
            let _inner_panic = MemoryGuardHandle::install(inner_guard);
            panic!("unwind");
        });

        match token.check().unwrap_err() {
            crate::Error::ResourceLimit { name, limit, .. } => {
                assert_eq!(name, crate::Error::CONCURRENT_LOGICAL_WORKSPACE_LIMIT);
                assert_eq!(limit, 1);
            }
            other => panic!("expected outer limit after unwind, got: {other:?}"),
        }
    }

    assert!(token.check().is_ok());
}

/// Explicit cancellation takes precedence over the memory guard.
#[test]
fn explicit_cancellation_takes_precedence_over_memory_guard() {
    fn trip_guard() -> crate::Result<()> {
        Err(crate::Error::resource_limit(
            crate::Error::WASM_LINEAR_MEMORY_LIMIT,
            1024,
            false,
        ))
    }

    let token = CancelToken::new();
    let _handle = MemoryGuardHandle::install(trip_guard);

    token.cancel();
    assert!(token.is_cancelled());
    let err = token.check().unwrap_err();
    assert!(err.to_string().contains("query cancelled"));
}
