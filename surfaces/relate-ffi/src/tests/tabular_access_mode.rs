use crate::abi::relate_status;
use crate::relate_free_string;
use crate::result::*;
use crate::support::{
    cell, int_of, require_message, result_error_shape, run, run_any, take_error_json, Session,
};
use crate::tabular::*;
use std::os::raw::c_char;
use std::ptr;

const REFUSAL_CODE: &str = "Neo.ClientError.Statement.AccessMode";

/// A statement failure's error shape (ADR-0502 §2): the call succeeded and
/// the failure rides the result, which this reads and destroys.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
unsafe fn refusal_shape(conn: *mut relate_connection, cypher: &str) -> serde_json::Value {
    let result = unsafe { run_any(conn, cypher) };
    assert_eq!(unsafe { relate_result_is_error(result) }, 1, "{cypher}");
    let shape = unsafe { result_error_shape(result) };
    unsafe { relate_destroy_result(result) };
    shape
}

/// The read mode's refusal: the AccessMode code and its message.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
unsafe fn assert_refused(conn: *mut relate_connection, cypher: &str) {
    let shape = unsafe { refusal_shape(conn, cypher) };
    assert_eq!(shape["code"], REFUSAL_CODE, "{cypher}");
    require_message(&shape, cypher, "Writing in read access mode not allowed");
}

#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
unsafe fn count_probes(conn: *mut relate_connection) -> i64 {
    let result = unsafe { run(conn, "MATCH (n:Probe) RETURN count(n) AS n") };
    let n = unsafe { int_of(cell(result, 0, 0)) };
    unsafe { relate_destroy_result(result) };
    n
}

#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
unsafe fn set_mode(conn: *mut relate_connection, mode: i32) {
    assert!(matches!(
        unsafe { relate_conn_set_access_mode(conn, mode, ptr::null_mut()) },
        relate_status::RELATE_OK
    ));
}

/// ADR-0887: `relate_conn_set_access_mode` arms the engine's read access
/// mode on a writable connection. Writes are refused at admission with the
/// AccessMode error on the result, reads run, `0` restores writing, and the
/// getter reports the armed mode.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_access_mode_refuses_writes_and_restores() {
    let session = Session::open();
    let (_db, conn) = session.handles();
    // SAFETY: test drives the FFI with handles and out-params it owns.
    unsafe {
        assert_eq!(relate_conn_access_mode(conn), ACCESS_WRITE);
        set_mode(conn, ACCESS_READ);
        assert_eq!(relate_conn_access_mode(conn), ACCESS_READ);

        assert_refused(conn, "CREATE (:Probe {k: 1})");
        assert_refused(conn, "EXPLAIN CREATE (:Probe)");
        assert_refused(conn, "CALL { CREATE (:Probe) } RETURN 1 AS n");
        assert_refused(
            conn,
            "CREATE CONSTRAINT probe_k FOR (n:Probe) REQUIRE n.k IS UNIQUE",
        );
        assert_refused(conn, "CALL db.createLabel('Probe')");
        assert_refused(conn, "CALL db.checkpoint()");

        let one = run(conn, "RETURN 1 AS n");
        assert_eq!(int_of(cell(one, 0, 0)), 1);
        relate_destroy_result(one);
        relate_destroy_result(run(conn, "EXPLAIN RETURN 1 AS n"));

        // Sticky until set again, and nothing was written.
        assert_eq!(count_probes(conn), 0);
        set_mode(conn, ACCESS_WRITE);
        assert_eq!(relate_conn_access_mode(conn), ACCESS_WRITE);
        relate_destroy_result(run(conn, "CREATE (:Probe {k: 1})"));
        assert_eq!(count_probes(conn), 1);
    }
}

/// A mode the ABI does not know is a boundary error and leaves the armed
/// mode untouched; a null handle is an error, and the getter reports `-1`.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_access_mode_rejects_unknown_and_null() {
    let session = Session::open();
    let (_db, conn) = session.handles();
    // SAFETY: test drives the FFI with handles and out-params it owns.
    unsafe {
        set_mode(conn, ACCESS_READ);
        for bad in [2, -1, i32::MAX] {
            let mut error_json: *mut c_char = ptr::null_mut();
            assert!(matches!(
                relate_conn_set_access_mode(conn, bad, &mut error_json),
                relate_status::RELATE_ERROR
            ));
            let shape = take_error_json(error_json);
            require_message(&shape, "a bad access mode", "unknown access mode");
            assert_eq!(relate_conn_access_mode(conn), ACCESS_READ);
        }

        let mut error_json: *mut c_char = ptr::null_mut();
        assert!(matches!(
            relate_conn_set_access_mode(ptr::null_mut(), ACCESS_READ, &mut error_json),
            relate_status::RELATE_ERROR
        ));
        relate_free_string(error_json);
        assert_eq!(relate_conn_access_mode(ptr::null_mut()), -1);
    }
}

/// The setter never lifts a read-only open: `0` on a read-only handle still
/// refuses writes (the other gate, `WriteOnReadOnlyAccessDatabase`).
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_access_mode_write_does_not_lift_a_read_only_open() {
    let dir = tempfile::tempdir().unwrap();
    let uri = dir.path().join("store").to_str().unwrap().to_string();
    // The store must exist before a read-only open: create it writable.
    drop(Session::open_uri(&uri));
    let session = Session::open_read_only(&uri);
    let (_db, conn) = session.handles();
    // SAFETY: test drives the FFI with handles and out-params it owns.
    unsafe {
        set_mode(conn, ACCESS_WRITE);
        let shape = refusal_shape(conn, "CREATE (:Probe)");
        assert_eq!(shape["kind"], "WriteOnReadOnlyAccessDatabase");
        relate_destroy_result(run(conn, "RETURN 'ok' AS s"));
    }
}
