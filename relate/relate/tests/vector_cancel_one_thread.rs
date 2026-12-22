//! In-flight cancellation of an exact vector scan pinned to one query thread
//! (`RELATE_QUERY_THREADS=1`, the serial scan arm; ADR-0111, GitHub issue
//! 1961). The scenarios and their calibration live in
//! `common::vector_cancel`; the default-thread run is
//! `integration/vector_cancellation.rs`.
//!
//! This file is its own test binary: the thread count is read from the
//! process environment at query time, so pinning it in the shared
//! `integration` binary would change every sibling's execution path.

mod common;

use common::vector_cancel;

/// The serial scan is fast at the issue's 8 dimensions (about 17 million
/// carriers per second), so this binary widens the vectors to keep the
/// population small enough to build quickly.
const SERIAL_DIMS: usize = 64;

/// Pin the whole process to one query thread before any store opens. Every
/// test in this binary wants the pin and sets the same value, so the
/// concurrent tests cannot disagree.
fn pin_one_thread() {
    std::env::set_var("RELATE_QUERY_THREADS", "1");
}

#[test]
fn one_thread_exact_procedure_scan_cancels() {
    pin_one_thread();
    vector_cancel::procedure_scan_cancels(SERIAL_DIMS);
}

#[test]
fn one_thread_exact_search_clause_scan_cancels() {
    pin_one_thread();
    vector_cancel::search_clause_scan_cancels(SERIAL_DIMS);
}
