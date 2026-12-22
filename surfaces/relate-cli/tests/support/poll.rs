//! Bounded deadline polling shared by CLI e2e test harnesses.

use std::time::{Duration, Instant};

/// Poll `probe` every `step` until it returns `Some(value)` or `timeout`
/// elapses, returning `None` on expiry.
#[allow(dead_code)]
pub fn poll_until<T>(
    timeout: Duration,
    step: Duration,
    mut probe: impl FnMut() -> Option<T>,
) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(step);
    }
}
