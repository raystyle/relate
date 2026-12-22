//! The walk-work counter (ADR-0978's follow-up): every expression and clause
//! the shared walkers visit adds one, so a statement's front-end walk work
//! can be bounded by its text length the way allocations are, including a
//! walk that repeats work without allocating. Compiled only under the
//! non-default `fuzz-counters` feature; without it [`tick`] is empty and
//! nothing is exported.

use std::sync::atomic::{AtomicU64, Ordering};

static VISITS: AtomicU64 = AtomicU64::new(0);

/// Count one visited node.
#[inline(always)]
pub(crate) fn tick() {
    VISITS.fetch_add(1, Ordering::Relaxed);
}

/// Zero the counter.
pub fn reset_visits() {
    VISITS.store(0, Ordering::Relaxed);
}

/// The visits since the last [`reset_visits`].
pub fn visits() -> u64 {
    VISITS.load(Ordering::Relaxed)
}
