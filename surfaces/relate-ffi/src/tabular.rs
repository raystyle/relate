//! Tabular / multi-connection C ABI (language clients) — the one client API
//! of ABI v2 (ADR-0502 §3).
//!
//! This surface carries the crate-wide contracts:
//!
//! - **One error channel (ADR-0502 §2).** A statement failure rides the
//!   result — [`relate_query_params`] returns `RELATE_OK` with an
//!   error result ([`crate::result::pack_error_result`]); every other failure fills the
//!   failing call's trailing `char **error_json` out-param with the one
//!   error shape ([`crate::abi::error_shape_json`]), caller-owned and freed
//!   with [`crate::relate_free_string`]. There is no thread-local
//!   error slot.
//! - **Panic containment.** Every entry point runs its work under
//!   [`std::panic::catch_unwind`]; a caught panic poisons the database or
//!   connection handle (later calls return `RELATE_ERROR` / `0` / NULL
//!   with the internal-stage error shape). Close/destroy entry points
//!   still free poisoned handles.
//! - **One value path (ADR-0502 §1).** Result cells cross as typed value
//!   handles ([`crate::value`]): each cell converts once with
//!   [`relate::value_to_cypher`] into a result-owned root handle, read
//!   through [`crate::result::relate_value_at`] and the walker's
//!   accessors. Parameters arrive as the typed params builder
//!   ([`crate::params`], ADR-0502 §4), lowered without a JSON intermediate.
//!
//! The result handle, its packers and its accessors live in their own
//! [`crate::result`] module; this module owns the database and connection
//! handles and their lifecycle entry points.

#![expect(
    non_camel_case_types,
    reason = "the C ABI types keep their relate_* names from relate.h"
)]

use std::ffi::CString;
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};

use relate::{
    AccessMode, CancelHandle, CloneOptions, Connection, CreateMode, Database, OpenMode, OpenOptions,
};

use crate::abi::{
    boundary_error_json, engine_error_json, panic_message, read_bytes, read_cstr,
    read_cstr_borrowed, relate_status, report, RenderedError,
};
use crate::params::{self, relate_params};
use crate::result::{pack_error_result, pack_result, relate_query_result};

pub(crate) mod cancel;

fn ok() -> relate_status {
    relate_status::RELATE_OK
}

/// Error message returned by every operation on a poisoned handle — the
/// guards' own refusal, beside the poison flags that raise it.
const POISONED_MESSAGE: &str = "handle poisoned by a previous panic; free it and open a new one";

pub struct relate_database {
    db: Database,
    /// Set once a panic has been caught while operating on this handle; a
    /// poisoned database rejects every further operation. Atomic because a
    /// database may be shared across threads (connections may not).
    poisoned: AtomicBool,
}

pub struct relate_connection {
    conn: Mutex<Connection>,
    /// The connection's cancel handle (ADR-0906), kept outside the mutex a
    /// running statement holds, so handing out a handle never waits for it.
    cancel: CancelHandle,
    /// Set once a panic has been caught while operating on this connection.
    poisoned: AtomicBool,
}

/// What the one handle guard needs from a handle type: its poison flag and
/// the refusal text for a null pointer.
trait Guarded {
    const NULL_MESSAGE: &'static str;
    fn poisoned(&self) -> &AtomicBool;
}

impl Guarded for relate_database {
    const NULL_MESSAGE: &'static str = "null database";
    fn poisoned(&self) -> &AtomicBool {
        &self.poisoned
    }
}

impl Guarded for relate_connection {
    const NULL_MESSAGE: &'static str = "null connection";
    fn poisoned(&self) -> &AtomicBool {
        &self.poisoned
    }
}

/// The one null/poison gate over both handle types: reject a null or
/// poisoned handle and hand back the live reference.
///
/// # Safety
/// `ptr` must be null or a valid pointer previously returned by the
/// handle's constructor; the returned reference must not outlive it.
unsafe fn admit<'a, H: Guarded>(ptr: *mut H) -> Result<&'a H, RenderedError> {
    if ptr.is_null() {
        return Err(boundary_error_json(H::NULL_MESSAGE));
    }
    // SAFETY: `ptr` is non-null and valid per this function's contract.
    let handle = unsafe { &*ptr };
    if handle.poisoned().load(Ordering::SeqCst) {
        return Err(boundary_error_json(POISONED_MESSAGE));
    }
    Ok(handle)
}

/// Admit a handle ([`admit`]), then run `op` on it under the shared
/// containment ([`contain`]), which poisons the handle on unwind.
///
/// # Safety
/// `ptr` must be null or a valid pointer previously returned by the
/// handle's constructor.
unsafe fn guard<H: Guarded>(
    ptr: *mut H,
    op: impl FnOnce(&H) -> Result<(), RenderedError>,
) -> Result<(), RenderedError> {
    // SAFETY: forwarded contract.
    let handle = unsafe { admit(ptr)? };
    contain(Some(handle.poisoned()), || op(handle))
}

/// Run a database operation under `catch_unwind`, rejecting null or poisoned
/// handles and poisoning the handle if `op` unwinds. The `Err` half is the
/// rendered ADR-0502 §2 error shape ([`RenderedError`]), ready for the
/// caller's `error_json` out-param.
///
/// # Safety
/// `db` must be null or a valid pointer previously returned by
/// [`relate_database_open`].
pub(crate) unsafe fn guard_db<F>(db: *mut relate_database, op: F) -> Result<(), RenderedError>
where
    F: FnOnce(&Database) -> Result<(), RenderedError>,
{
    // SAFETY: forwarded contract.
    unsafe { guard(db, |handle| op(&handle.db)) }
}

/// Run a connection operation under `catch_unwind` with the connection mutex
/// held, rejecting null or poisoned handles and poisoning the connection if
/// `op` unwinds. The `Err` half is the rendered ADR-0502 §2 error shape
/// ([`RenderedError`]), ready for the caller's `error_json` out-param.
///
/// # Safety
/// `conn` must be null or a valid pointer previously returned by
/// [`relate_connect_namespace`].
pub(crate) unsafe fn guard_conn<F>(conn: *mut relate_connection, op: F) -> Result<(), RenderedError>
where
    F: FnOnce(&mut Connection) -> Result<(), RenderedError>,
{
    // SAFETY: forwarded contract.
    let handle = unsafe { admit(conn)? };
    // The lock sits outside the containment, so an unwinding `op` never
    // poisons the mutex: the handle's poison flag is the single record of
    // a caught panic. A thread that queued on the lock while another
    // panicked re-checks the flag once it holds the lock.
    let mut c = handle
        .conn
        .lock()
        .map_err(|_| boundary_error_json(POISONED_MESSAGE))?;
    if handle.poisoned.load(Ordering::SeqCst) {
        return Err(boundary_error_json(POISONED_MESSAGE));
    }
    contain(Some(&handle.poisoned), || op(&mut c))
}

/// The containment skeleton every guarded call shares (ADR-0502 §2):
/// `op` runs under `catch_unwind`; its failure passes through, an unwind
/// reports the genericized panic message and — when a handle is in
/// play — poisons it, so every later call refuses without touching the
/// possibly-inconsistent state. The guards pass their handle's poison
/// flag; the no-handle entry points (the database opens, the bytes
/// clone) pass `None`: a constructor that panics leaves nothing alive
/// to poison. Plain safe code — the raw-pointer dereferences stay in
/// the guards, where they belong; the reference `poisoned` belongs to
/// the live handle `op` runs on by construction (the guard holds it).
fn contain(
    poisoned: Option<&AtomicBool>,
    op: impl FnOnce() -> Result<(), RenderedError>,
) -> Result<(), RenderedError> {
    match catch_unwind(AssertUnwindSafe(op)) {
        Ok(result) => result,
        Err(payload) => {
            if let Some(poisoned) = poisoned {
                poisoned.store(true, Ordering::SeqCst);
            }
            Err(boundary_error_json(&panic_message(payload)))
        }
    }
}

/// The constructor half every database-opening entry point shares
/// (ADR-0502 §2): refuse a NULL out-param, pre-null it (a failed call
/// leaves `*out` NULL), run `open` inside the boundary containment so a
/// panic never unwinds across the FFI boundary, and box the opened
/// database into `out` on success. The decode of the call's own
/// arguments belongs to `open`, inside the containment.
///
/// # Safety
/// `out` must be null or a writable out-param per the C header.
unsafe fn open_into(
    out: *mut *mut relate_database,
    open: impl FnOnce() -> Result<Database, RenderedError>,
) -> Result<(), RenderedError> {
    if out.is_null() {
        return Err(boundary_error_json("null out pointer"));
    }
    // SAFETY: `out` is non-null (checked above) and writable per the caller contract.
    unsafe {
        *out = ptr::null_mut();
    }
    contain(None, || {
        let db = open()?;
        // SAFETY: `out` is non-null (checked above) and writable per the caller contract.
        unsafe {
            *out = Box::into_raw(Box::new(relate_database {
                db,
                poisoned: AtomicBool::new(false),
            }));
        }
        Ok(())
    })
}

/// The installed folder codec extensions become the process's codec
/// provider at the first path open, so a store that names its folder codec
/// opens with no codec argument. Only a path open can reach a folder store:
/// the bytes grammar opens a `.rl` bundle and clones into a new store.
fn ensure_codec_provider() {
    static REGISTERED: Once = Once::new();
    REGISTERED.call_once(|| relate_codec_host::register(|_| None));
}

fn opened_db(result: relate::Result<Database>) -> Result<Database, RenderedError> {
    let db = result.map_err(|e| engine_error_json(&e))?;
    for warning in db.preview_warnings() {
        eprintln!("{warning}");
    }
    Ok(db)
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
unsafe fn database_open(
    uri: *const c_char,
    out: *mut *mut relate_database,
    mode: OpenMode,
) -> Result<(), RenderedError> {
    // The URI decodes inside the containment, like every boundary read.
    let open = || {
        // SAFETY: `uri` is null or a valid C string per the caller
        // contract; the one decode idiom, like every other boundary read.
        let uri = unsafe { read_cstr(uri) }.map_err(|m| boundary_error_json(&m))?;
        ensure_codec_provider();
        opened_db(Database::open_with(&uri, OpenOptions::with_mode(mode)))
    };
    // SAFETY: forwarded contract; `open_into` checks `out`.
    unsafe { open_into(out, open) }
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
pub unsafe extern "C" fn relate_database_open(
    uri: *const c_char,
    out: *mut *mut relate_database,
    error_json: *mut *mut c_char,
) -> relate_status {
    // SAFETY: forwarded to `database_open`, which checks `out` and `uri`.
    unsafe { report(database_open(uri, out, OpenMode::Writable), error_json) }
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
pub unsafe extern "C" fn relate_database_open_read_only(
    uri: *const c_char,
    out: *mut *mut relate_database,
    error_json: *mut *mut c_char,
) -> relate_status {
    // SAFETY: forwarded to `database_open`, which checks `out` and `uri`.
    unsafe { report(database_open(uri, out, OpenMode::ReadOnly), error_json) }
}

/// ADR-0890's create-mode values, the ABI spelling of
/// `OpenOptions::create` — the header's `relate_create_mode` enum with
/// its explicit values (so the ABI never depends on declaration order).
/// A raw `i32` crosses the boundary, so an unknown value is a typed
/// error, never an invalid enum — the access-mode precedent.
/// [`relate_database_open`] stays the `RELATE_CREATE_IF_MISSING`
/// spelling; the read-only entry point keeps its own.
pub(crate) const CREATE_IF_MISSING: i32 = 0;
pub(crate) const CREATE_MUST_EXIST: i32 = 1;
pub(crate) const CREATE_MUST_NOT_EXIST: i32 = 2;

/// The writable open carrying a create mode (ADR-0890):
/// `RELATE_CREATE_IF_MISSING` is exactly [`relate_database_open`];
/// `RELATE_CREATE_MUST_EXIST` never creates — a missing store is the
/// kind `StoreNotFound` refusal, a zero-length `.rl` file the
/// invalid-store-file one; `RELATE_CREATE_MUST_NOT_EXIST` creates
/// only — an existing store is the kind `StoreAlreadyExists` refusal,
/// and of N concurrent opens exactly one wins. An unknown enum value
/// is a refused call. Same out-param and error channel rules as
/// [`relate_database_open`].
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_database_open_with_create(
    uri: *const c_char,
    mode: i32,
    out: *mut *mut relate_database,
    error_json: *mut *mut c_char,
) -> relate_status {
    // An unknown value is a refused call, never an implicit default:
    // a caller passing 7 gets the boundary refusal, not IF_MISSING.
    let create = match mode {
        CREATE_IF_MISSING => CreateMode::IfMissing,
        CREATE_MUST_EXIST => CreateMode::MustExist,
        CREATE_MUST_NOT_EXIST => CreateMode::MustNotExist,
        other => {
            // The out-param contract holds on every exit: a refused call
            // leaves `*out` NULL (the guarantee `open_into` gives the
            // other paths, which this arm bypasses).
            if !out.is_null() {
                // SAFETY: `out` is non-null (checked above) and writable
                // per the caller contract.
                unsafe {
                    *out = ptr::null_mut();
                }
            }
            return unsafe {
                report(
                    Err(boundary_error_json(&format!(
                        "unknown relate_create_mode value {other}: expected 0 (if_missing), 1 (must_exist) or 2 (must_not_exist)"
                    ))),
                    error_json,
                )
            };
        }
    };
    let open = move || {
        // SAFETY: `uri` is null or a valid C string per the caller
        // contract; the one decode idiom, like every other boundary read.
        let uri = unsafe { read_cstr(uri) }.map_err(|m| boundary_error_json(&m))?;
        ensure_codec_provider();
        opened_db(Database::open_with(
            &uri,
            OpenOptions {
                create,
                ..Default::default()
            },
        ))
    };
    // SAFETY: `open_into` checks `out`.
    let result = unsafe { open_into(out, open) };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// The ephemeral bytes grammar (ADR-0835): the store a `.rl` bundle's
/// bytes carry, opened as a read-only view with no host file, no lock
/// and no filesystem touch. Writes and checkpoints refuse exactly like
/// [`relate_database_open_read_only`]'s handle; the durable form of the
/// same bytes is [`relate_database_clone_from_bytes`].
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
pub unsafe extern "C" fn relate_database_open_bytes(
    ptr: *const u8,
    len: usize,
    out: *mut *mut relate_database,
    error_json: *mut *mut c_char,
) -> relate_status {
    // The bytes decode inside the containment, under the
    // trusted-length contract.
    let open = || {
        // SAFETY: `ptr` is null or valid for `len` bytes per the
        // trusted-length contract.
        let bytes =
            unsafe { read_bytes(ptr, len, "pointer") }.map_err(|m| boundary_error_json(&m))?;
        opened_db(Database::open_bundle_bytes(bytes, OpenOptions::default()))
    };
    // SAFETY: forwarded contract; `open_into` checks `out`.
    let result = unsafe { open_into(out, open) };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// The durable-target bytes grammar (ADR-0835): the store a `.rl`
/// bundle's bytes carry, published into a new store at `dest` by the
/// clone machinery — `dest`'s suffix picks the format (a `.rl` bundle,
/// else a Native directory), `dest` must not already exist, a failure
/// removes what it created, and the clone is a writable store.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
pub unsafe extern "C" fn relate_database_clone_from_bytes(
    ptr: *const u8,
    len: usize,
    dest: *const c_char,
    error_json: *mut *mut c_char,
) -> relate_status {
    // The clone owns no handle, so there is nothing to poison: the whole
    // call runs under the plain boundary containment.
    let result = contain(None, || {
        // SAFETY: `ptr` is null or valid for `len` bytes per the
        // trusted-length contract.
        let bytes =
            unsafe { read_bytes(ptr, len, "pointer") }.map_err(|m| boundary_error_json(&m))?;
        // SAFETY: `dest` is null or a valid C string per the caller contract.
        let dest = unsafe { read_cstr(dest) }.map_err(|m| boundary_error_json(&m))?;
        Database::clone_from_bytes(bytes, &dest, CloneOptions::default())
            .map_err(|e| engine_error_json(&e))
    });
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
pub unsafe extern "C" fn relate_database_close(db: *mut relate_database) -> relate_status {
    if db.is_null() {
        return relate_status::RELATE_ERROR;
    }
    // SAFETY: `db` is non-null (checked above) and uniquely owned from
    // `relate_database_open` or `relate_database_open_read_only`.
    let boxed = unsafe { Box::from_raw(db) };
    // Dropping a poisoned handle's engine could, in principle, panic from an
    // inconsistent state; contain any unwind so it never crosses into C.
    let _ = catch_unwind(AssertUnwindSafe(move || drop(boxed)));
    ok()
}

/// The one connect entry point (ADR-0220): nulls and pre-nulls `out`, runs
/// the connect under [`guard_db`] (panic containment + poisoning), and
/// boxes the connection into `out` on success. A NULL `name` selects the
/// default `neo4j` namespace; a non-NULL `name` is decoded with [`read_cstr`]
/// and connected into that namespace.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_connect_namespace(
    db: *mut relate_database,
    name: *const c_char,
    out: *mut *mut relate_connection,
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
    let result = unsafe {
        guard_db(db, |d| {
            let conn = if name.is_null() {
                d.connect()
            } else {
                // SAFETY: `name` is null or a valid C string per the caller contract.
                d.connect_namespace(&read_cstr(name).map_err(|m| boundary_error_json(&m))?)
            };
            match conn {
                Ok(conn) => {
                    let cancel = conn.cancel_handle();
                    // SAFETY: `out` is non-null (checked above) and writable per the caller contract.
                    *out = Box::into_raw(Box::new(relate_connection {
                        conn: Mutex::new(conn),
                        cancel,
                        poisoned: AtomicBool::new(false),
                    }));
                    Ok(())
                }
                Err(e) => Err(engine_error_json(&e)),
            }
        })
    };
    // SAFETY: the out-param contract was checked above; `report` fills it on failure.
    unsafe { report(result, error_json) }
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_conn_set_namespace(
    conn: *mut relate_connection,
    name: *const c_char,
    error_json: *mut *mut c_char,
) -> relate_status {
    let result = unsafe {
        guard_conn(conn, |c| {
            // SAFETY: `name` is null or a valid C string per the caller contract.
            let name = read_cstr(name).map_err(|m| boundary_error_json(&m))?;
            c.set_namespace(&name).map_err(|e| engine_error_json(&e))
        })
    };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// Bound each following statement on the connection to `timeout_ms`
/// (ADR-0692); `0` clears the bound. The connection's budget is the
/// caller's own choice, so a failure past it reports the
/// client-configuration timeout code.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_conn_set_statement_timeout(
    conn: *mut relate_connection,
    timeout_ms: u64,
    error_json: *mut *mut c_char,
) -> relate_status {
    let result = unsafe {
        guard_conn(conn, |c| {
            c.set_statement_timeout(
                (timeout_ms != 0).then(|| std::time::Duration::from_millis(timeout_ms)),
            );
            Ok(())
        })
    };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// The access-mode codes of the C ABI (ADR-0887): `relate_access_mode` in
/// the header. A raw `i32` crosses the boundary, so an unknown value is a
/// typed error, never an invalid enum.
pub(crate) const ACCESS_WRITE: i32 = 0;
pub(crate) const ACCESS_READ: i32 = 1;

/// Set the connection's access mode (ADR-0742, ADR-0887): `1` arms the read
/// mode, under which the plan gate refuses every statement that would change
/// the graph or the catalog at admission (`42N02`); `0` restores the default
/// write mode. Sticky until set again. A read-only handle's own refusal is a
/// separate gate and is not lifted by `0`.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_conn_set_access_mode(
    conn: *mut relate_connection,
    mode: i32,
    error_json: *mut *mut c_char,
) -> relate_status {
    let result = unsafe {
        guard_conn(conn, |c| {
            let mode = match mode {
                ACCESS_WRITE => AccessMode::Write,
                ACCESS_READ => AccessMode::Read,
                other => {
                    return Err(boundary_error_json(&format!(
                        "unknown access mode {other}: expected 0 (write) or 1 (read)"
                    )))
                }
            };
            c.set_access_mode(mode);
            Ok(())
        })
    };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// The connection's access mode as armed by `relate_conn_set_access_mode`:
/// `0` write, `1` read, `-1` for a null or poisoned handle. A
/// scoped helper reads it to restore the previous mode.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
pub unsafe extern "C" fn relate_conn_access_mode(conn: *mut relate_connection) -> i32 {
    let mut mode = -1;
    // SAFETY: forwarded contract.
    let _ = unsafe {
        guard_conn(conn, |c| {
            mode = match c.access_mode() {
                AccessMode::Write => ACCESS_WRITE,
                AccessMode::Read => ACCESS_READ,
            };
            Ok(())
        })
    };
    mode
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
pub unsafe extern "C" fn relate_disconnect(conn: *mut relate_connection) -> relate_status {
    if conn.is_null() {
        return relate_status::RELATE_ERROR;
    }
    // SAFETY: `conn` is non-null (checked above) and uniquely owned from
    // `relate_connect_namespace`.
    let boxed = unsafe { Box::from_raw(conn) };
    let _ = catch_unwind(AssertUnwindSafe(move || drop(boxed)));
    ok()
}

/// The one statement-boundary body (ADR-0220's query, ADR-0773's
/// classify): the engine's two `(&mut Connection, &str, BTreeMap<String,
/// Value>) -> Result<QueryResult>` entry points share their shape, so the
/// out-param checks, the guarded decode and the result packing have one
/// home, parameterized over `run` alone.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
unsafe fn statement_boundary(
    conn: *mut relate_connection,
    cypher: *const c_char,
    params: *const relate_params,
    out: *mut *mut relate_query_result,
    error_json: *mut *mut c_char,
    run: fn(
        &mut Connection,
        &str,
        std::collections::BTreeMap<String, relate::Value>,
    ) -> relate::Result<relate::QueryResult>,
) -> relate_status {
    if out.is_null() {
        // SAFETY: the out-param is null, which `report` tolerates as opt-out.
        return unsafe { report(Err(boundary_error_json("null out pointer")), error_json) };
    }
    // SAFETY: `out` is non-null (checked above) and writable per the caller contract.
    unsafe {
        *out = ptr::null_mut();
    }
    // All fallible decoding (UTF-8 decode, params lowering) runs inside the
    // guarded closure so the whole body is covered by `catch_unwind`; only
    // the infallible null checks are left outside.
    let result = unsafe {
        guard_conn(conn, |c| {
            // SAFETY: `cypher` is null or a valid C string per the caller contract.
            let cypher = read_cstr_borrowed(cypher).map_err(|m| boundary_error_json(&m))?;
            // SAFETY: `params` is null or a live builder per the caller contract.
            let params = params::statement_params(params).map_err(|m| boundary_error_json(&m))?;
            match run(c, cypher, params) {
                // SAFETY: `out` is non-null (checked above) and writable per
                // the caller contract; both halves install exactly one
                // result the caller destroys.
                Ok(r) => {
                    *out = pack_result(r);
                    Ok(())
                }
                Err(e) => {
                    *out = pack_error_result(&e);
                    Ok(())
                }
            }
        })
    };
    // SAFETY: the out-param contract was checked above; `report` fills it on failure.
    unsafe { report(result, error_json) }
}

/// The one query entry point (ADR-0220). `params` is a typed params builder
/// (ADR-0502 §4), read and not modified; NULL runs the statement with no
/// parameters.
///
/// A statement failure rides the result (ADR-0502 §2): the call returns
/// `RELATE_OK` with an error result (`relate_result_is_error` is
/// 1). `RELATE_ERROR` is reserved for connection-level failures,
/// reported through the trailing `error_json` out-param like every other
/// status call.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
pub unsafe extern "C" fn relate_query_params(
    conn: *mut relate_connection,
    cypher: *const c_char,
    params: *const relate_params,
    out: *mut *mut relate_query_result,
    error_json: *mut *mut c_char,
) -> relate_status {
    // SAFETY: forwarded to the shared boundary body.
    unsafe {
        statement_boundary(
            conn,
            cypher,
            params,
            out,
            error_json,
            Connection::query_with_params,
        )
    }
}

/// Classify a statement without executing it (ADR-0773): the plan-derived
/// query type, the structured plan tree and the plan-time notifications of
/// the statement **as sent** — the `EXPLAIN` run's result shape with no
/// `EXPLAIN` keyword wrapped around the caller's text, so a syntax error
/// echoes the caller's own statement with the caret at the caller's own
/// column, byte-identical to what [`relate_query_params`] reports for it.
/// Parameters bind like [`relate_query_params`]'s, so the plan is exactly
/// the run's. A caller-typed `PROFILE` classifies as the statement it
/// wraps and never runs: `PROFILE CREATE (n)` answers query type `w` and
/// leaves the graph untouched.
///
/// The result and error channels are [`relate_query_params`]'s exactly: a
/// statement failure rides the result (`RELATE_OK` with an error result),
/// `RELATE_ERROR` is reserved for connection-level failures through the
/// trailing `error_json` out-param.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
pub unsafe extern "C" fn relate_classify_params(
    conn: *mut relate_connection,
    cypher: *const c_char,
    params: *const relate_params,
    out: *mut *mut relate_query_result,
    error_json: *mut *mut c_char,
) -> relate_status {
    // SAFETY: forwarded to the shared boundary body.
    unsafe { statement_boundary(conn, cypher, params, out, error_json, Connection::classify) }
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_conn_begin(
    conn: *mut relate_connection,
    error_json: *mut *mut c_char,
) -> relate_status {
    let result = unsafe { guard_conn(conn, |c| c.begin().map_err(|e| engine_error_json(&e))) };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// Commit the connection's explicit transaction (ADR-0502 §7; the status
/// shape is ADR-0510): `RELATE_OK` with `*bookmark_out` the
/// transaction's bookmark as a caller-owned string — the engine's
/// `relate:<n>` commit-sequence form, freed with
/// [`crate::relate_free_string`] — or `*bookmark_out` NULL when the
/// transaction committed nothing (no write ran, or every write was a
/// no-op): no bookmark is fabricated for a commit that crossed no WAL
/// boundary. A failure keeps the convention of every fallible status
/// call: `RELATE_ERROR` with `*bookmark_out` NULL and the trailing
/// `error_json` out-param filled with the ADR-0502 §2 shape — the status
/// alone distinguishes a failure from an empty commit, even for a caller
/// that opted out of the detail. A NULL `bookmark_out` is a refused call
/// (`RELATE_ERROR`, the transaction NOT committed): every payload
/// out-param of this ABI refuses NULL, and commit is the durability
/// boundary — the bookmark is never silently discarded.
///
/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_conn_commit(
    conn: *mut relate_connection,
    bookmark_out: *mut *mut c_char,
    error_json: *mut *mut c_char,
) -> relate_status {
    if bookmark_out.is_null() {
        // SAFETY: `error_json` is null or a writable out-param per the
        // caller contract.
        return unsafe { report(Err(boundary_error_json("null out pointer")), error_json) };
    }
    // SAFETY: `bookmark_out` is non-null (checked above) and writable per
    // the caller contract; both outcomes below leave it set exactly once.
    unsafe {
        *bookmark_out = ptr::null_mut();
    }
    let mut bookmark: Option<String> = None;
    let result = unsafe {
        guard_conn(conn, |c| match c.commit() {
            Ok(bm) => {
                bookmark = bm;
                Ok(())
            }
            Err(e) => Err(engine_error_json(&e)),
        })
    };
    if let Err(json) = result {
        // SAFETY: `error_json` is null or a writable out-param per the
        // caller contract; `report` fills it and returns RELATE_ERROR
        // with `*bookmark_out` still NULL.
        return unsafe { report(Err(json), error_json) };
    }
    if let Some(bm) = bookmark {
        // The engine's ADR-0310 form `relate:<n>` — a colon and
        // decimal digits, no interior NUL; construction is the invariant.
        let c = CString::new(bm).expect("bookmark contains no interior NUL");
        // SAFETY: `bookmark_out` is non-null (checked above) and writable
        // per the caller contract.
        unsafe {
            *bookmark_out = c.into_raw();
        }
    }
    ok()
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_conn_rollback(
    conn: *mut relate_connection,
    error_json: *mut *mut c_char,
) -> relate_status {
    let result = unsafe { guard_conn(conn, |c| c.rollback().map_err(|e| engine_error_json(&e))) };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}

/// # Safety
/// Pointer arguments must be null or valid for this call, matching the C header.
#[no_mangle]
#[expect(clippy::undocumented_unsafe_blocks, reason = "C ABI, see relate.h")]
pub unsafe extern "C" fn relate_checkpoint(
    db: *mut relate_database,
    error_json: *mut *mut c_char,
) -> relate_status {
    let result = unsafe { guard_db(db, |d| d.checkpoint().map_err(|e| engine_error_json(&e))) };
    // SAFETY: `error_json` is null or a writable out-param per the caller contract.
    unsafe { report(result, error_json) }
}
