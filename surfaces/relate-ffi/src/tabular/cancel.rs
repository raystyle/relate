//! The connection cancel handle (ADR-0906): a handle onto the connection's
//! cancel slot, handed out by [`relate_conn_cancel_handle`], cancelled from
//! any thread with [`relate_cancel_handle_cancel`] and released with
//! [`relate_cancel_handle_free`].

use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use relate::CancelHandle;

use super::{guard, relate_connection};
use crate::abi::{boundary_error_json, relate_status, report};

/// A connection's cancel handle (ADR-0906): it shares a slot with the
/// connection, not the connection, so it outlives `relate_disconnect` and
/// cancelling it needs no connection lock.
pub struct relate_cancel_handle {
    handle: CancelHandle,
}

/// Hand out the connection's cancel handle (ADR-0906) into `out`, under the
/// connection's usual one-call-at-a-time rule. The caller owns
/// the handle and frees it with [`relate_cancel_handle_free`]; each call
/// returns a fresh handle onto the same connection.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
pub unsafe extern "C" fn relate_conn_cancel_handle(
    conn: *mut relate_connection,
    out: *mut *mut relate_cancel_handle,
    error_json: *mut *mut c_char,
) -> relate_status {
    if out.is_null() {
        // SAFETY: the out-param is null, which `report` tolerates as opt-out.
        return unsafe { report(Err(boundary_error_json("null out pointer")), error_json) };
    }
    // SAFETY: `out` is non-null (checked above) and writable per the caller contract.
    unsafe {
        *out = ptr::null_mut();
    }
    // SAFETY: `conn` is null or a valid connection per the caller contract.
    let result = unsafe {
        guard(conn, |handle| {
            // SAFETY: `out` is non-null (checked above) and writable.
            *out = Box::into_raw(Box::new(relate_cancel_handle {
                handle: handle.cancel.clone(),
            }));
            Ok(())
        })
    };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// Request the cancel of the statement running on the handle's connection
/// (ADR-0906). Safe from any thread and lock-free against the connection;
/// a no-op between statements, after the connection was disconnected, and
/// for a NULL handle.
///
/// # Safety
/// `handle` must be null or a live handle from [`relate_conn_cancel_handle`].
#[no_mangle]
pub unsafe extern "C" fn relate_cancel_handle_cancel(handle: *mut relate_cancel_handle) {
    if handle.is_null() {
        return;
    }
    // SAFETY: `handle` is non-null and live per the caller contract; the
    // reference is shared, and the handle's slot is itself thread-safe.
    let handle = unsafe { &*handle };
    let _ = catch_unwind(AssertUnwindSafe(|| handle.handle.cancel()));
}

/// Release a cancel handle (ADR-0906); NULL is a no-op. Freeing a handle
/// twice, or cancelling it after freeing it, is undefined behaviour like any
/// freed C handle.
///
/// # Safety
/// `handle` must be null or a live handle from [`relate_conn_cancel_handle`],
/// not used again after this call.
#[no_mangle]
pub unsafe extern "C" fn relate_cancel_handle_free(handle: *mut relate_cancel_handle) {
    if handle.is_null() {
        return;
    }
    // SAFETY: `handle` is non-null and uniquely owned per the caller contract.
    let boxed = unsafe { Box::from_raw(handle) };
    let _ = catch_unwind(AssertUnwindSafe(move || drop(boxed)));
}
