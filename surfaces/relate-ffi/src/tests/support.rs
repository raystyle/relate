//! The shared test-driver hub: the connection openers, the query runners
//! and the value readers every FFI suite drives the ABI through. One home
//! for them, so a suite imports `crate::support`, never a sibling suite.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

use crate::abi::relate_status;
use crate::relate_free_string;
use crate::result::*;
use crate::tabular::*;
use crate::value::*;

/// Open a `:memory:` database with no connection, asserting success.
///
/// # Safety
/// The returned handle is owned by the caller and must be freed with
/// `relate_database_close`.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn open_memory_db() -> *mut relate_database {
    unsafe { open_db(":memory:") }
}

/// `relate_database_open` on `uri`, asserting success — the URI spelling
/// of [`open_with`]'s open call.
///
/// # Safety
/// The returned handle is owned by the caller and must be freed with
/// `relate_database_close`.
unsafe fn open_db(uri: &str) -> *mut relate_database {
    let uri = CString::new(uri).unwrap();
    // SAFETY: test drives the FFI with out-params it owns.
    unsafe { open_with(|out| relate_database_open(uri.as_ptr(), out, ptr::null_mut())) }
}

/// The open half every opener shares, keyed on the open call: run
/// `open` against a null `db` out-param and assert `RELATE_OK` — no
/// connection. The returned handle is owned by the caller; the FFI
/// call inside `open` is what its closure's own context must justify.
fn open_with(
    open: impl FnOnce(*mut *mut relate_database) -> relate_status,
) -> *mut relate_database {
    let mut db: *mut relate_database = ptr::null_mut();
    assert!(matches!(open(&mut db), relate_status::RELATE_OK));
    db
}

/// Open a `:memory:` database with one connection (the NULL-name default
/// `neo4j` namespace), asserting success.
///
/// # Safety
/// The returned handles are owned by the caller and must be freed with
/// `relate_disconnect` and `relate_database_close`.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn open_memory() -> (*mut relate_database, *mut relate_connection) {
    let db = unsafe { open_memory_db() };
    (db, unsafe { connect_default(db) })
}

/// Connect `db`'s default-namespace connection, asserting success — the
/// shared tail of the openers above.
///
/// # Safety
/// `db` must be a live handle; the returned connection is owned by the
/// caller and must be freed with `relate_disconnect`.
unsafe fn connect_default(db: *mut relate_database) -> *mut relate_connection {
    let mut conn: *mut relate_connection = ptr::null_mut();
    // SAFETY: test drives the FFI with an out-param it owns.
    unsafe {
        assert!(matches!(
            // The one connect entry point (ADR-0220): NULL name = "neo4j".
            relate_connect_namespace(db, ptr::null(), &mut conn, ptr::null_mut()),
            relate_status::RELATE_OK
        ));
    }
    conn
}

/// An owning `:memory:` session: one database and its default-namespace
/// connection, freed on drop (connection first), so a test never
/// hand-writes the disconnect/close tail and a failing assert still
/// releases both handles.
pub(crate) struct Session {
    db: *mut relate_database,
    conn: *mut relate_connection,
}

impl Session {
    /// Open the session, asserting success.
    #[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
    pub(crate) fn open() -> Self {
        // SAFETY: the session takes ownership of the handle
        // `open_memory_db` returns and frees it in `drop`.
        unsafe { Self::from_db(open_memory_db()) }
    }

    /// [`Session::open`] over an arbitrary store URI — a `.rl` path, a
    /// Native directory — for suites whose grammar is not `:memory:`.
    #[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
    pub(crate) fn open_uri(uri: &str) -> Self {
        // SAFETY: the session takes ownership of the handle `open_db`
        // returns and frees it in `drop`.
        unsafe { Self::from_db(open_db(uri)) }
    }

    /// [`Session::open`] over an existing store opened read-only
    /// (`relate_database_open_read_only`, ADR-0136).
    #[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
    pub(crate) fn open_read_only(uri: &str) -> Self {
        let uri = CString::new(uri).unwrap();
        // SAFETY: the session takes ownership of the handle the open
        // returns and frees it in `drop`.
        unsafe {
            Self::from_db(open_with(|out| {
                relate_database_open_read_only(uri.as_ptr(), out, ptr::null_mut())
            }))
        }
    }

    /// [`Session::open`] over a `.rl` bundle's bytes (ADR-0835) — the
    /// ephemeral read-only grammar.
    #[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
    pub(crate) fn open_bytes(bytes: &[u8]) -> Self {
        // SAFETY: test drives the FFI with a buffer it owns for the
        // call's duration; the session takes ownership of the handles
        // and frees them in `drop`.
        unsafe {
            Self::from_db(open_with(|out| {
                relate_database_open_bytes(bytes.as_ptr(), bytes.len(), out, ptr::null_mut())
            }))
        }
    }

    /// The assembly seam every session opener above shares: connect the
    /// default namespace over an opened database and take both handles.
    /// The tuple opener `open_memory` keeps its own pair for suites
    /// that want raw handles.
    ///
    /// # Safety
    /// `db` must be a live handle the caller transfers to the session,
    /// which frees it in `drop`.
    unsafe fn from_db(db: *mut relate_database) -> Self {
        // SAFETY: `db` is live per the contract; the session owns both
        // handles and frees them in `drop`.
        unsafe {
            let conn = connect_default(db);
            Session { db, conn }
        }
    }

    /// The borrowed raw handles; valid until the session drops.
    pub(crate) fn handles(&self) -> (*mut relate_database, *mut relate_connection) {
        (self.db, self.conn)
    }
}

impl Drop for Session {
    #[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
    fn drop(&mut self) {
        // SAFETY: the session uniquely owns each handle, freed once.
        unsafe {
            relate_disconnect(self.conn);
            relate_database_close(self.db);
        }
    }
}

/// The transport half every statement helper shares: call `entry` with
/// `cypher` and `params`, asserting the transport succeeded and a result
/// came back. The result may be an error result (a statement failure
/// rides the result, ADR-0502 §2): the caller inspects and destroys it.
///
/// # Safety
/// `conn` must be a live connection from `open_memory`; `params` null or
/// a live builder.
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
pub(crate) unsafe fn call_statement(
    entry: unsafe extern "C" fn(
        *mut relate_connection,
        *const c_char,
        *const crate::params::relate_params,
        *mut *mut relate_query_result,
        *mut *mut c_char,
    ) -> relate_status,
    conn: *mut relate_connection,
    cypher: &str,
    params: *const crate::params::relate_params,
    what: &str,
) -> *mut relate_query_result {
    let q = CString::new(cypher).unwrap();
    let mut result: *mut relate_query_result = ptr::null_mut();
    let mut error_json: *mut c_char = ptr::null_mut();
    // SAFETY: test drives the FFI with a handle, strings and out-params it
    // owns.
    unsafe {
        assert!(
            matches!(
                entry(conn, q.as_ptr(), params, &mut result, &mut error_json),
                relate_status::RELATE_OK
            ),
            "{what} failed: {}",
            take_error_json(error_json)
        );
    }
    assert!(!result.is_null());
    result
}

/// Run `cypher` with `params` through one of the ABI's two statement
/// entry points (they share their exact signature), asserting the
/// transport succeeded AND the statement produced a good result (the
/// caller destroys it) — the one run helper every suite shares; `run`,
/// `run_query` and `run_classify` are its spellings.
///
/// # Safety
/// `conn` must be a live connection from `open_memory`; `params` null or
/// a live builder.
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn run_statement(
    entry: unsafe extern "C" fn(
        *mut relate_connection,
        *const c_char,
        *const crate::params::relate_params,
        *mut *mut relate_query_result,
        *mut *mut c_char,
    ) -> relate_status,
    conn: *mut relate_connection,
    cypher: &str,
    params: *const crate::params::relate_params,
    what: &str,
) -> *mut relate_query_result {
    let result = unsafe { call_statement(entry, conn, cypher, params, what) };
    // The status is only the transport verdict: a failing statement rides
    // the result, so a good result is asserted here too.
    // SAFETY: test owns the result handle and reads its result-owned
    // strings before destroying it.
    unsafe {
        assert_eq!(
            relate_result_is_error(result),
            0,
            "statement failed: {:?}",
            CStr::from_ptr(relate_result_error_json(result))
        );
    }
    result
}

/// Run `cypher` with `params` through the query entry point, asserting
/// the transport succeeded AND the statement produced a good result (the
/// caller destroys it) — [`run_statement`]'s query spelling.
///
/// # Safety
/// `conn` must be a live connection from `open_memory`; `params` null or
/// a live builder.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn run_query(
    conn: *mut relate_connection,
    cypher: &str,
    params: *const crate::params::relate_params,
) -> *mut relate_query_result {
    unsafe { run_statement(relate_query_params, conn, cypher, params, "query") }
}

/// `run_query` with no parameters.
///
/// # Safety
/// `conn` must be a live connection from `open_memory`.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn run(conn: *mut relate_connection, cypher: &str) -> *mut relate_query_result {
    unsafe { run_query(conn, cypher, ptr::null()) }
}

/// `run` for a statement that may fail: the transport must succeed, the
/// result may be an error result the caller inspects and destroys.
///
/// # Safety
/// `conn` must be a live connection from `open_memory`.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn run_any(
    conn: *mut relate_connection,
    cypher: &str,
) -> *mut relate_query_result {
    unsafe { call_statement(relate_query_params, conn, cypher, ptr::null(), "query") }
}

/// Classify `cypher` with `params` through the classify entry point
/// (ADR-0773), asserting the transport succeeded AND the statement
/// classified to a good result (the caller destroys it) —
/// [`run_statement`]'s classify spelling.
///
/// # Safety
/// `conn` must be a live connection from `open_memory`; `params` null or
/// a live builder.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn run_classify(
    conn: *mut relate_connection,
    cypher: &str,
    params: *const crate::params::relate_params,
) -> *mut relate_query_result {
    unsafe { run_statement(relate_classify_params, conn, cypher, params, "classify") }
}

/// The root handle of cell (`row`, `col`), asserted present.
///
/// # Safety
/// `result` must be a live good result.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn cell(
    result: *mut relate_query_result,
    row: i64,
    col: i64,
) -> *const relate_value {
    let v = unsafe { relate_value_at(result, row, col) };
    assert!(!v.is_null(), "cell ({row}, {col}) is in range");
    v
}

/// An INT handle's value, asserted in-kind.
///
/// # Safety
/// `v` must be a live handle.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn int_of(v: *const relate_value) -> i64 {
    unsafe { component(relate_value_int, v) }
}

/// A STRING (or RELATIONSHIP type) handle's text, asserted in-kind.
///
/// # Safety
/// `v` must be a live handle.
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn str_of(v: *const relate_value) -> String {
    unsafe { text(relate_value_string(v, ptr::null_mut())) }
}

/// A result-owned C string as a Rust string; NULL panics.
///
/// # Safety
/// `p` must be a non-NULL, live result-owned NUL-terminated string (NULL panics).
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn text(p: *const c_char) -> String {
    assert!(!p.is_null(), "an in-kind string accessor");
    unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_string()
}

/// One i64 temporal component read through `read`, asserted in-kind.
///
/// # Safety
/// `v` must be a live handle.
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub(crate) unsafe fn component(
    read: unsafe extern "C" fn(*const relate_value, *mut i64) -> relate_status,
    v: *const relate_value,
) -> i64 {
    let mut out = 0;
    assert!(matches!(
        unsafe { read(v, &mut out) },
        relate_status::RELATE_OK
    ));
    out
}

/// Assert the error shape's message carries `part` — the one
/// message-token check, both channels' asserts in one form.
pub(crate) fn require_message(shape: &serde_json::Value, what: &str, part: &str) {
    assert!(
        shape["message"].as_str().is_some_and(|m| m.contains(part)),
        "{what}: expected the message to carry '{part}': {shape}"
    );
}

/// An error result's ADR-0502 §2 shape, parsed — the result-owned
/// channel's read (no free), the mirror of [`take_error_json`]'s
/// caller-owned one.
///
/// # Safety
/// `result` must be a live error result.
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
pub(crate) unsafe fn result_error_shape(result: *mut relate_query_result) -> serde_json::Value {
    // SAFETY: the result owns the string for this read.
    unsafe {
        let json = text(relate_result_error_json(result));
        serde_json::from_str(&json).expect("the error channel carries JSON")
    }
}

/// Take a caller-owned `error_json` out-param string, parse it as the
/// ADR-0502 §2 shape, and free it — the one copy of the read the error
/// channel's tests share.
///
/// # Safety
/// `error_json` must be non-null and hold a string the FFI filled in.
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
pub(crate) unsafe fn take_error_json(error_json: *mut c_char) -> serde_json::Value {
    // SAFETY: the caller guarantees a non-null FFI-owned NUL-terminated
    // string; `relate_free_string` takes it back exactly once.
    unsafe {
        let text = text(error_json);
        relate_free_string(error_json);
        serde_json::from_str(&text).expect("the error channel carries JSON")
    }
}

/// Assert a parsed error shape is the CE unknown-database rejection for
/// `name`: the `Graph not found: <name>` message and Neo4j's
/// DatabaseNotFound code — the one check unknown and hidden (ADR-0830)
/// namespace names share.
pub(crate) fn assert_database_not_found(shape: &serde_json::Value, name: &str) {
    assert!(
        shape["message"]
            .as_str()
            .is_some_and(|m| m.ends_with(&format!("Graph not found: {name}"))),
        "error shape: {shape}"
    );
    assert_eq!(shape["code"], "Neo.ClientError.Database.DatabaseNotFound");
}
