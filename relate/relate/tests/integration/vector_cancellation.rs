//! In-flight cancellation of an exact vector scan under the default query
//! threads (ADR-0111, GitHub issue 1961). The scenarios and their
//! calibration live in `common::vector_cancel`; the one-thread run is its own
//! binary (`tests/vector_cancel_one_thread.rs`) because the thread count is a
//! process-wide environment variable.

use crate::common;

use common::vector_cancel;

#[test]
fn cancelling_an_exact_procedure_scan_returns_cancelled() {
    vector_cancel::procedure_scan_cancels(8);
}

#[test]
fn cancelling_an_exact_search_clause_scan_returns_cancelled() {
    vector_cancel::search_clause_scan_cancels(8);
}

#[test]
fn cancelling_an_exact_relationship_search_scan_returns_cancelled() {
    vector_cancel::relationship_search_scan_cancels(8);
}
