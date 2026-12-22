//! Background timeout supervisor shared by timed and corpus executions.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use relate::CancelToken;

#[derive(Default)]
enum WatchdogState {
    #[default]
    Idle,
    Armed {
        deadline: Instant,
        token: CancelToken,
    },
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PollAction {
    Wait,
    WaitTimeout(Duration),
    Exit,
}

impl WatchdogState {
    fn arm(&mut self, deadline: Instant, token: CancelToken) {
        match self {
            Self::Idle | Self::Armed { .. } => {
                *self = Self::Armed { deadline, token };
            }
            Self::Shutdown => {}
        }
    }

    fn disarm(&mut self) {
        match self {
            Self::Idle | Self::Armed { .. } => *self = Self::Idle,
            Self::Shutdown => {}
        }
    }

    fn shutdown(&mut self) {
        *self = Self::Shutdown;
    }

    fn poll(&mut self, now: Instant) -> PollAction {
        match self {
            Self::Shutdown => PollAction::Exit,
            Self::Idle => PollAction::Wait,
            Self::Armed { deadline, token } => {
                if now >= *deadline {
                    token.cancel();
                    *self = Self::Idle;
                    PollAction::Wait
                } else {
                    PollAction::WaitTimeout(*deadline - now)
                }
            }
        }
    }
}

/// One background thread that cancels the armed token when its deadline
/// passes. Arming and disarming are a lock and a notify, so the watchdog
/// costs no thread spawn per execution.
pub struct Watchdog {
    state: Arc<(Mutex<WatchdogState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    #[expect(
        clippy::clone_on_ref_ptr,
        reason = "unsizing coercion blocks Arc::clone"
    )]
    pub fn new() -> Self {
        let state = Arc::new((Mutex::new(WatchdogState::default()), Condvar::new()));
        let shared = state.clone();
        let thread = std::thread::Builder::new()
            .name("query-latency-watchdog".into())
            .spawn(move || {
                let (lock, cv) = &*shared;
                let mut state = lock.lock().unwrap();
                loop {
                    match state.poll(Instant::now()) {
                        PollAction::Exit => return,
                        PollAction::Wait => state = cv.wait(state).unwrap(),
                        PollAction::WaitTimeout(wait) => {
                            state = cv.wait_timeout(state, wait).unwrap().0;
                        }
                    }
                }
            })
            .expect("spawning the watchdog thread");
        Self {
            state,
            thread: Some(thread),
        }
    }

    fn transition(&self, f: impl FnOnce(&mut WatchdogState)) {
        let (lock, cv) = &*self.state;
        f(&mut lock.lock().unwrap());
        cv.notify_one();
    }

    pub fn arm(&self, token: CancelToken, timeout: Duration) {
        self.transition(|s| s.arm(Instant::now() + timeout, token));
    }

    pub fn disarm(&self) {
        self.transition(WatchdogState::disarm);
    }
}

impl Default for Watchdog {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.transition(WatchdogState::shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_cancels_only_past_the_deadline() {
        let w = Watchdog::new();
        let quick = CancelToken::new();
        w.arm(quick.clone(), Duration::from_secs(60));
        w.disarm();
        let slow = CancelToken::new();
        w.arm(slow.clone(), Duration::from_millis(20));
        let t = Instant::now();
        while !slow.is_cancelled() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(slow.is_cancelled());
        assert!(!quick.is_cancelled());
    }

    #[test]
    fn watchdog_state_transitions_enforce_terminal_shutdown() {
        let t0 = Instant::now();
        let mut state = WatchdogState::default();
        assert_eq!(state.poll(t0), PollAction::Wait);

        let first = CancelToken::new();
        state.arm(t0 + Duration::from_millis(50), first.clone());
        assert_eq!(
            state.poll(t0 + Duration::from_millis(20)),
            PollAction::WaitTimeout(Duration::from_millis(30))
        );
        assert!(!first.is_cancelled());

        let second = CancelToken::new();
        state.arm(t0 + Duration::from_millis(100), second.clone());
        assert_eq!(
            state.poll(t0 + Duration::from_millis(100)),
            PollAction::Wait
        );
        assert!(!first.is_cancelled());
        assert!(second.is_cancelled());
        assert_eq!(
            state.poll(t0 + Duration::from_millis(100)),
            PollAction::Wait
        );

        let disarmed = CancelToken::new();
        state.arm(t0 + Duration::from_millis(200), disarmed.clone());
        state.disarm();
        assert_eq!(
            state.poll(t0 + Duration::from_millis(300)),
            PollAction::Wait
        );
        assert!(!disarmed.is_cancelled());

        let active = CancelToken::new();
        state.arm(t0 + Duration::from_millis(250), active.clone());
        state.shutdown();
        assert_eq!(
            state.poll(t0 + Duration::from_millis(500)),
            PollAction::Exit
        );
        assert!(!active.is_cancelled());

        let after_shutdown = CancelToken::new();
        state.arm(t0 + Duration::from_millis(10), after_shutdown.clone());
        assert_eq!(
            state.poll(t0 + Duration::from_millis(500)),
            PollAction::Exit
        );
        assert!(!after_shutdown.is_cancelled());

        state.disarm();
        assert_eq!(
            state.poll(t0 + Duration::from_millis(500)),
            PollAction::Exit
        );
    }
}
