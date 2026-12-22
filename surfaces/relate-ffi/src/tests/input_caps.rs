//! The ADR-0257 input caps through the C ABI: the query text size and every
//! recursive construct the parser guards, each pinned at exactly `N`
//! (accepted: the statement runs and returns its value through the value
//! accessors) and `N + 1` (refused: an error result whose ADR-0502 §2 shape
//! carries the syntax error class). The table is the one `relate`'s
//! `Database` suite runs (`relate_test_support::input_caps`), so a construct
//! added there is pinned here too; refusals are matched on the shape's
//! typed fields (`code`, `gql_status`, `stage`, `kind`), never its message.
//!
//! The statement runs on a 2 MiB caller stack (tokio's worker default), so
//! a row also proves the cap fires before any stack is spent.

use relate_core::STORE_CONFIG_FILE;
use relate_error::{ErrorStage, GQLSTATUS_SYNTAX, SYNTAX_ERROR_CODE};
use relate_parser::parser::{MAX_NESTING_DEPTH, MAX_QUERY_BYTES};
use relate_test_support::cap_table::{assert_table_well_formed, judge, Expectation};
use relate_test_support::input_caps::{self, Answer, InputCap, CALLER_STACK_BYTES};
use relate_test_support::run_with_stack;

use crate::result::*;
use crate::support::{cell, int_of, result_error_shape, run, run_any, Session};
use crate::value::*;

/// The refusal every row expects at `N + 1`: the syntax class, in the error
/// result's ADR-0502 §2 shape (code, GQLSTATUS, stage, kind).
#[derive(Clone, Copy, Debug)]
struct TypedSyntax;

impl TypedSyntax {
    fn matches(self, shape: &serde_json::Value) -> bool {
        (
            shape["code"].as_str(),
            shape["gql_status"].as_str(),
            shape["stage"].as_str(),
            shape["kind"].as_str(),
        ) == (
            Some(SYNTAX_ERROR_CODE),
            Some(GQLSTATUS_SYNTAX),
            Some(ErrorStage::Compile.as_str()),
            // The binding kind of the syntax class, from the engine's one table.
            Some(relate::binding_error_metadata(&relate::Error::syntax("")).0),
        )
    }
}

const EXPECTATION: Expectation<TypedSyntax> = Expectation::Target(TypedSyntax);

/// A session over a directory store whose committed `relate.yaml` opts in
/// the preview features the row needs (ADR-0719): the typed, per-store
/// source, so no process-environment state is shared between tests.
fn session_for(dir: &tempfile::TempDir, row: &InputCap) -> Session {
    let features: Vec<&str> = row.preview.iter().map(|f| f.kebab_name()).collect();
    // Store-config format version 1 (`relate-storage`'s `store_config`).
    relate_test_support::write_file(
        &dir.path().join(STORE_CONFIG_FILE),
        format!("version: 1\npreview: [{}]\n", features.join(", ")).as_bytes(),
    );
    Session::open_uri(relate_test_support::uri(dir.path()))
}

/// Read cell (0, 0) of a good result and assert it is `answer` for `n`.
fn assert_answer(result: *mut relate_query_result, answer: Answer, n: usize, cap: &str) {
    // SAFETY: `result` is a live good result the caller owns; every handle
    // read below is borrowed from it and none outlives the caller's destroy.
    // Read only for an answer: an `Any` row may return no row at all.
    let root = || unsafe { cell(result, 0, 0) };
    match answer {
        Answer::Any => {}
        Answer::True => {
            let mut out = 0u8;
            // SAFETY: the root is a live handle, `out` a writable byte.
            let status = unsafe { relate_value_bool(root(), &mut out) };
            assert!(
                matches!(status, crate::abi::relate_status::RELATE_OK) && out == 1,
                "cap `{cap}` at N = {n} must return true"
            );
        }
        Answer::One => {
            // SAFETY: the root is a live INT handle.
            assert_eq!(unsafe { int_of(root()) }, 1, "cap `{cap}` at N = {n}");
        }
        Answer::OneWrappedInLists => {
            let mut node = root();
            for level in 0..n {
                // SAFETY: `node` is a live handle.
                let len = unsafe { relate_value_list_len(node) };
                // SAFETY: `node` is a live handle.
                let child = unsafe { relate_value_list_get(node, 0) };
                assert_eq!(len, 1, "cap `{cap}` level {level} is a one-element list");
                assert!(!child.is_null(), "cap `{cap}` level {level} has a child");
                node = child;
            }
            // SAFETY: `node` is a live INT handle.
            assert_eq!(unsafe { int_of(node) }, 1, "cap `{cap}` innermost value");
        }
    }
}

/// Run one row on `session`: `N` accepted with its answer, `N + 1` refused
/// with the typed syntax shape.
fn probe(session: &Session, row: &InputCap) {
    let (_, conn) = session.handles();
    for statement in row.setup {
        // SAFETY: `conn` is live for the session; `run` asserts a good result.
        let done = unsafe { run(conn, statement) };
        // SAFETY: the result is live and destroyed exactly once.
        unsafe { relate_destroy_result(done) };
    }
    // SAFETY: `conn` is live; a good result is asserted by `run`.
    let accepted = unsafe { run(conn, &(row.build)(row.n)) };
    assert_answer(accepted, row.answer, row.n, row.cap);
    // SAFETY: the result is live and destroyed exactly once.
    unsafe { relate_destroy_result(accepted) };

    // SAFETY: `conn` is live; the transport succeeds and the failure rides
    // the result (ADR-0502 §2).
    let refused = unsafe { run_any(conn, &(row.build)(row.n + 1)) };
    // SAFETY: `refused` is a live result.
    let is_error = unsafe { relate_result_is_error(refused) };
    assert_eq!(
        is_error,
        1,
        "cap `{}` must refuse N + 1 = {}",
        row.cap,
        row.n + 1
    );
    // SAFETY: `refused` is a live error result (asserted above).
    let shape = unsafe { result_error_shape(refused) };
    judge(row.cap, &EXPECTATION, |refusal| refusal.matches(&shape));
    // SAFETY: the result is live and destroyed exactly once.
    unsafe { relate_destroy_result(refused) };
}

#[test]
fn every_input_cap_is_exact_at_n_and_refused_at_n_plus_1_through_the_c_abi() {
    run_with_stack(CALLER_STACK_BYTES, || {
        for row in input_caps::rows(MAX_QUERY_BYTES, MAX_NESTING_DEPTH as usize) {
            let dir = tempfile::tempdir().unwrap();
            probe(&session_for(&dir, &row), &row);
        }
    });
}

#[test]
fn the_c_abi_input_cap_table_is_well_formed() {
    let rows = input_caps::rows(MAX_QUERY_BYTES, MAX_NESTING_DEPTH as usize);
    assert_table_well_formed(rows.iter().map(|row| (row.cap, &EXPECTATION)));
}
