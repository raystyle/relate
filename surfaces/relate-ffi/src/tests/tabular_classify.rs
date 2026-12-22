//! `relate_classify_params` (ADR-0773): the statement classified **as
//! sent**, nothing executed — the three invariants every client surface
//! pins: a `PROFILE`-wrapped write answers `w` and leaves the graph
//! untouched, a syntax error echoes the caller's own statement with the
//! caller's caret (byte-identical to the plain run's report, no injected
//! `EXPLAIN` prefix), and bound parameters make the plan exactly the
//! run's.

use crate::params::*;
use crate::result::*;
use crate::support::{cell, int_of, run, run_classify, run_query, take_error_json, text, Session};
use crate::tabular::relate_classify_params;
use std::ffi::CString;
use std::ptr;

/// The result-owned string of an accessor, or `None` on NULL.
///
/// # Safety
/// `p` must be null or a live result-owned NUL-terminated string.
unsafe fn maybe_text(p: *const std::os::raw::c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: non-null, result-owned and NUL-terminated per the accessor's
    // contract.
    Some(unsafe { text(p) })
}

/// Classification never executes: `PROFILE CREATE (n)` answers query type
/// `w`, carries its plan, and leaves the graph empty — under the bare
/// write too.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_classify_profile_write_answers_write_and_creates_nothing() {
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns.
    unsafe {
        let session = Session::open();
        let (_, conn) = session.handles();

        for src in ["CREATE (n:Person)", "PROFILE CREATE (n:Person)"] {
            let result = run_classify(conn, src, ptr::null());
            assert_eq!(
                text(relate_result_query_type(result)),
                "w",
                "{src} classifies as the write it is"
            );
            assert_eq!(relate_result_is_write_routed(result), 1, "{src}");
            // The EXPLAIN run's shape: a plan, no columns, no rows.
            assert!(!relate_result_plan_json(result).is_null());
            assert_eq!(relate_row_count(result), 0);
            assert_eq!(relate_column_count(result), 0);
            relate_destroy_result(result);
        }

        let result = run(conn, "MATCH (n:Person) RETURN count(n) AS c");
        assert_eq!(int_of(cell(result, 0, 0)), 0);
        relate_destroy_result(result);
    }
}

/// A syntax error rides the result (RELATE_OK, error result) and echoes
/// the caller's own statement — the same text a plain run reports, no
/// injected `EXPLAIN` prefix, the caret at the caller's own column.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_classify_syntax_error_echoes_the_statement_as_sent() {
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns.
    unsafe {
        let session = Session::open();
        let (_, conn) = session.handles();
        let q = CString::new("MATCH (n RETURN n").unwrap();

        let mut classified: *mut relate_query_result = ptr::null_mut();
        let mut error_json: *mut std::os::raw::c_char = ptr::null_mut();
        assert!(matches!(
            relate_classify_params(
                conn,
                q.as_ptr(),
                ptr::null(),
                &mut classified,
                &mut error_json
            ),
            crate::abi::relate_status::RELATE_OK
        ));
        assert!(error_json.is_null(), "a statement failure rides the result");
        assert_eq!(relate_result_is_error(classified), 1);
        let classified_text = text(relate_result_error_json(classified));
        relate_destroy_result(classified);

        // The plain run's report for the same statement, from its own
        // error result.
        let mut ran: *mut relate_query_result = ptr::null_mut();
        assert!(matches!(
            crate::tabular::relate_query_params(
                conn,
                q.as_ptr(),
                ptr::null(),
                &mut ran,
                ptr::null_mut()
            ),
            crate::abi::relate_status::RELATE_OK
        ));
        assert_eq!(relate_result_is_error(ran), 1);
        let ran_text = text(relate_result_error_json(ran));
        relate_destroy_result(ran);

        assert_eq!(classified_text, ran_text, "the caller's own echo");
        let message = serde_json::from_str::<serde_json::Value>(&classified_text)
            .expect("the error shape is JSON");
        let message = message["message"].as_str().unwrap();
        assert!(
            message.contains("MATCH (n RETURN n"),
            "the caller's text: {message}"
        );
        assert!(
            !message.contains("EXPLAIN"),
            "no injected prefix: {message}"
        );
    }
}

/// Parameters bind: the classification's plan is exactly the run's, and a
/// parameter-typed statement plans against the bound values.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_classify_binds_parameters() {
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns.
    unsafe {
        let session = Session::open();
        let (_, conn) = session.handles();

        let params = relate_params_new();
        let name = CString::new("name").unwrap();
        let value = CString::new("Ada").unwrap();
        assert!(matches!(
            relate_params_put_string(params, name.as_ptr(), value.as_ptr(), 3, ptr::null_mut()),
            crate::abi::relate_status::RELATE_OK
        ));

        let classified = run_classify(conn, "MATCH (n:Person {name: $name}) RETURN n", params);
        assert_eq!(text(relate_result_query_type(classified)), "r");
        assert_eq!(relate_result_is_write_routed(classified), 0);
        let classified_plan =
            maybe_text(relate_result_plan_json(classified)).expect("the plan rides the result");
        relate_destroy_result(classified);

        let ran = run_query(
            conn,
            "EXPLAIN MATCH (n:Person {name: $name}) RETURN n",
            params,
        );
        let ran_plan = maybe_text(relate_result_plan_json(ran)).expect("EXPLAIN carries a plan");
        relate_destroy_result(ran);
        relate_params_free(params);

        assert_eq!(
            classified_plan, ran_plan,
            "the classification's plan is the run's plan"
        );
    }
}

/// A NULL out pointer is a refused call (RELATE_ERROR), like every other
/// payload out-param of this ABI.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_classify_refuses_a_null_out_pointer() {
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns.
    unsafe {
        let session = Session::open();
        let (_, conn) = session.handles();
        let q = CString::new("RETURN 1").unwrap();
        let mut error_json: *mut std::os::raw::c_char = ptr::null_mut();
        assert!(matches!(
            relate_classify_params(
                conn,
                q.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                &mut error_json
            ),
            crate::abi::relate_status::RELATE_ERROR
        ));
        let shape = take_error_json(error_json);
        assert_eq!(shape["message"], "null out pointer");
    }
}

/// Dead writes and read-only `LOAD CSV` report `query_type == "r"` (ADR-0937)
/// while keeping `relate_result_is_write_routed == 1` so callers enforcing
/// read-only gates can distinguish them from pure reads.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_classify_reports_write_routed_for_dead_writes_and_load_csv() {
    // SAFETY: test drives the FFI with handles, strings and out-params it owns.
    unsafe {
        let session = Session::open();
        let (_, conn) = session.handles();

        for src in [
            "MATCH (n) WHERE false CREATE (:Zed)",
            "LOAD CSV FROM 'file:///x.csv' AS r RETURN r",
        ] {
            let result = run_classify(conn, src, ptr::null());
            assert_eq!(text(relate_result_query_type(result)), "r", "{src}");
            assert_eq!(relate_result_is_write_routed(result), 1, "{src}");
            relate_destroy_result(result);
        }

        let pure_read = run_classify(conn, "MATCH (n) RETURN n", ptr::null());
        assert_eq!(text(relate_result_query_type(pure_read)), "r");
        assert_eq!(relate_result_is_write_routed(pure_read), 0);
        relate_destroy_result(pure_read);
    }
}
