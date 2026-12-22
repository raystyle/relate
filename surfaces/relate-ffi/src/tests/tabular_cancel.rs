use crate::abi::relate_status;
use crate::relate_free_string;
use crate::result::*;
use crate::support::{cell, open_memory_db, result_error_shape, run, str_of};
use crate::tabular::cancel::*;
use crate::tabular::*;
use std::ffi::CString;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const LONG: &str = "UNWIND range(1, 100000) AS a UNWIND range(1, 100000) AS b RETURN a + b";

/// A raw handle moved to the canceller thread: the handle is `Send + Sync`
/// by contract (ADR-0906), the pointer type just does not say so.
struct Sendable(usize);

fn connect(db: *mut crate::tabular::relate_database) -> *mut relate_connection {
    let name = CString::new("neo4j").unwrap();
    let mut conn: *mut relate_connection = ptr::null_mut();
    // SAFETY: `db` is a live database the test owns; the out-param is ours.
    let status = unsafe { relate_connect_namespace(db, name.as_ptr(), &mut conn, ptr::null_mut()) };
    assert!(matches!(status, relate_status::RELATE_OK));
    conn
}

fn handle_of(conn: *mut relate_connection) -> *mut relate_cancel_handle {
    let mut handle: *mut relate_cancel_handle = ptr::null_mut();
    // SAFETY: `conn` is a live connection the test owns; the out-param is ours.
    let status = unsafe { relate_conn_cancel_handle(conn, &mut handle, ptr::null_mut()) };
    assert!(matches!(status, relate_status::RELATE_OK));
    assert!(!handle.is_null());
    handle
}

/// ADR-0906: a cancel from another thread ends the running statement with
/// the ordinary cancellation, as a statement failure riding the result; the
/// connection stays usable.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_cancel_handle_ends_a_running_statement_from_another_thread() {
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns.
    unsafe {
        let db = open_memory_db();
        let conn = connect(db);
        let handle = handle_of(conn);
        let canceller = Sendable(handle as usize);
        // Cancel until the statement has ended: a cancel that lands before
        // it starts is dropped (ADR-0906).
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&done);
        let join = thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(20));
                relate_cancel_handle_cancel(canceller.0 as *mut relate_cancel_handle);
            }
        });
        let long = CString::new(LONG).unwrap();
        let mut failed: *mut relate_query_result = ptr::null_mut();
        assert!(matches!(
            relate_query_params(
                conn,
                long.as_ptr(),
                ptr::null(),
                &mut failed,
                ptr::null_mut()
            ),
            relate_status::RELATE_OK
        ));
        done.store(true, Ordering::Release);
        join.join().unwrap();
        assert_eq!(relate_result_is_error(failed), 1);
        let shape = result_error_shape(failed);
        assert_eq!(shape["message"], "query cancelled");
        relate_destroy_result(failed);

        let result = run(conn, "RETURN 'ok' AS s");
        assert_eq!(str_of(cell(result, 0, 0)), "ok");
        relate_destroy_result(result);
        relate_cancel_handle_free(handle);
        relate_disconnect(conn);
        relate_database_close(db);
    }
}

/// A cancel with no statement running is dropped: the next statement runs.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_cancel_between_statements_is_dropped() {
    // SAFETY: as above.
    unsafe {
        let db = open_memory_db();
        let conn = connect(db);
        let handle = handle_of(conn);
        relate_cancel_handle_cancel(handle);
        relate_cancel_handle_cancel(handle);
        let result = run(conn, "RETURN 'ok' AS s");
        assert_eq!(str_of(cell(result, 0, 0)), "ok");
        relate_destroy_result(result);
        relate_cancel_handle_free(handle);
        relate_disconnect(conn);
        relate_database_close(db);
    }
}

/// A handle outlives its connection as a no-op, and every handle of a
/// connection is its own allocation.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_cancel_handle_outlives_its_connection() {
    // SAFETY: as above; the handles are used only before being freed.
    unsafe {
        let db = open_memory_db();
        let conn = connect(db);
        let first = handle_of(conn);
        let second = handle_of(conn);
        assert_ne!(first, second);
        assert!(matches!(relate_disconnect(conn), relate_status::RELATE_OK));
        relate_cancel_handle_cancel(first);
        relate_cancel_handle_cancel(second);
        relate_cancel_handle_free(first);
        relate_cancel_handle_free(second);
        relate_database_close(db);
    }
}

/// Null arguments: `free` and `cancel` take NULL as a no-op, and the getter
/// refuses a NULL connection or out-param with the error shape.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_cancel_handle_null_arguments() {
    // SAFETY: NULL is the point of the test.
    unsafe {
        relate_cancel_handle_cancel(ptr::null_mut());
        relate_cancel_handle_free(ptr::null_mut());
        let mut handle: *mut relate_cancel_handle = ptr::null_mut();
        let mut err: *mut std::os::raw::c_char = ptr::null_mut();
        assert!(matches!(
            relate_conn_cancel_handle(ptr::null_mut(), &mut handle, &mut err),
            relate_status::RELATE_ERROR
        ));
        assert!(handle.is_null());
        assert!(!err.is_null());
        relate_free_string(err);

        let db = open_memory_db();
        let conn = connect(db);
        assert!(matches!(
            relate_conn_cancel_handle(conn, ptr::null_mut(), ptr::null_mut()),
            relate_status::RELATE_ERROR
        ));
        relate_disconnect(conn);
        relate_database_close(db);
    }
}
