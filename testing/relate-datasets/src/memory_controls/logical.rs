//! Read the cold graph's logical meter from a load-test server log.
//!
//! The child logs `logical-bytes <n>` after each successful statement when
//! `RELATE_LOG_LOGICAL_BYTES=1`. The reader waits until that log stops
//! growing so the last line is the statement that just finished.

use std::time::{Duration, Instant};

use super::harness::Server;

const SETTLE_WINDOW: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogStability {
    Unseen,
    Changed { len: usize },
    Settling { len: usize, since: Instant },
}

impl LogStability {
    fn observe(&mut self, observed_len: usize, now: Instant) -> bool {
        match *self {
            Self::Unseen => {
                *self = Self::Changed { len: observed_len };
                false
            }
            Self::Changed { len } if observed_len == len => {
                *self = Self::Settling { len, since: now };
                false
            }
            Self::Changed { .. } => {
                *self = Self::Changed { len: observed_len };
                false
            }
            Self::Settling { len, since } if observed_len == len => {
                now.saturating_duration_since(since) >= SETTLE_WINDOW
            }
            Self::Settling { .. } => {
                *self = Self::Changed { len: observed_len };
                false
            }
        }
    }
}

pub(crate) fn logical_bytes(server: &Server) -> Result<u64, String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut stability = LogStability::Unseen;
    loop {
        let log = server.log_text();
        let now = Instant::now();
        if stability.observe(log.len(), now) {
            if let Some(bytes) = latest(&log) {
                return Ok(bytes);
            }
        }
        if now >= deadline {
            return Err(format!("server never logged logical-bytes\n{log}"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn latest(log: &str) -> Option<u64> {
    log.lines().rev().find_map(|line| {
        line.trim()
            .strip_prefix("logical-bytes ")
            .and_then(|rest| rest.parse().ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_stability_transitions_through_unseen_changed_and_settling() {
        let t0 = Instant::now();
        let mut state = LogStability::Unseen;

        assert!(!state.observe(usize::MAX, t0));
        assert_eq!(state, LogStability::Changed { len: usize::MAX });

        assert!(!state.observe(42, t0 + Duration::from_millis(5)));
        assert_eq!(state, LogStability::Changed { len: 42 });

        let t_settle = t0 + Duration::from_millis(10);
        assert!(!state.observe(42, t_settle));
        assert_eq!(
            state,
            LogStability::Settling {
                len: 42,
                since: t_settle,
            }
        );

        assert!(!state.observe(42, t_settle + Duration::from_millis(49)));
        assert_eq!(
            state,
            LogStability::Settling {
                len: 42,
                since: t_settle,
            }
        );

        assert!(state.observe(42, t_settle + Duration::from_millis(50)));
    }

    #[test]
    fn log_stability_resets_when_log_grows_mid_settle() {
        let t0 = Instant::now();
        let mut state = LogStability::Unseen;

        assert!(!state.observe(10, t0));
        assert!(!state.observe(10, t0 + Duration::from_millis(10)));
        assert!(!state.observe(25, t0 + Duration::from_millis(40)));
        assert_eq!(state, LogStability::Changed { len: 25 });

        let t_resettle = t0 + Duration::from_millis(50);
        assert!(!state.observe(25, t_resettle));
        assert!(!state.observe(25, t_resettle + Duration::from_millis(49)));
        assert!(state.observe(25, t_resettle + Duration::from_millis(50)));
    }

    #[test]
    fn latest_extracts_final_valid_logical_bytes_line() {
        let log =
            "logical-bytes 128\nother line\nlogical-bytes not-a-number\n  logical-bytes 4096  \n";
        assert_eq!(latest(log), Some(4096));
        assert_eq!(latest("no meter lines here\n"), None);
    }
}
