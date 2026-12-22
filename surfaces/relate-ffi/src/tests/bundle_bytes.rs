//! The bundle-bytes grammars on the ABI (ADR-0835): the ephemeral
//! read-only open and the durable-target clone, driven end to end
//! through the C entry points — the path every language client takes.

use std::ffi::CString;
use std::os::raw::c_char;
use std::path::Path;
use std::ptr;

use crate::abi::relate_status;
use crate::result::{relate_destroy_result, relate_query_result, relate_result_is_error};
use crate::support::{
    cell, int_of, require_message, result_error_shape, run, take_error_json, Session,
};
use crate::tabular::{
    relate_checkpoint, relate_database, relate_database_clone_from_bytes,
    relate_database_open_bytes, relate_query_params,
};

/// Bytes of a `.rl` bundle holding one `:Seed` node with its commit still
/// in the WAL (closing never checkpoints): an open from these bytes
/// answers the node only by replaying the tail, exactly as a `.rl` path
/// open does.
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn seed_bundle_bytes(dir: &Path) -> Vec<u8> {
    let bundle = dir.join("seeded.rl");
    {
        let session = Session::open_uri(bundle.to_str().unwrap());
        let (_, conn) = session.handles();
        // SAFETY: the session owns the handles for the calls' duration;
        // the result is destroyed before it drops.
        unsafe {
            let created = run(conn, "CREATE (:Seed {name: 'ada'})");
            relate_destroy_result(created);
        }
    }
    std::fs::read(&bundle).unwrap()
}

/// An error-json out-param's message, freed by the read — the refusals'
/// one assert helper (the shape's other keys are the channel's own
/// contract, asserted below where they are the point).
///
/// # Safety
/// `error_json` must hold a string the FFI filled in.
unsafe fn error_message(error_json: *mut c_char) -> String {
    // SAFETY: non-null and FFI-owned per the contract; the take frees it.
    unsafe {
        take_error_json(error_json)["message"]
            .as_str()
            .expect("the error shape carries a string message")
            .to_string()
    }
}

/// The ephemeral grammar (ADR-0835): the bytes open answers the bundle's
/// rows — the un-checkpointed commit included, so the WAL tail replayed —
/// and refuses writes and checkpoints exactly like a read-only open: the
/// write is a statement failure that rides the result, the checkpoint a
/// status failure on the call's own error channel.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_open_bytes_queries_and_refuses_writes() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = seed_bundle_bytes(dir.path());
    let write = CString::new("CREATE (:Nope)").unwrap();
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns; the session frees the handles.
    unsafe {
        let session = Session::open_bytes(&bytes);
        let (db, conn) = session.handles();

        let counted = run(conn, "MATCH (n:Seed) RETURN count(n) AS n");
        assert_eq!(int_of(cell(counted, 0, 0)), 1);
        relate_destroy_result(counted);

        let mut failed: *mut relate_query_result = ptr::null_mut();
        assert!(matches!(
            relate_query_params(
                conn,
                write.as_ptr(),
                ptr::null(),
                &mut failed,
                ptr::null_mut()
            ),
            relate_status::RELATE_OK
        ));
        assert_eq!(relate_result_is_error(failed), 1);
        // SAFETY: the result is an error result, asserted above.
        let shape = result_error_shape(failed);
        require_message(&shape, "the write refusal", "read-only");
        relate_destroy_result(failed);

        let mut error_json: *mut c_char = ptr::null_mut();
        assert!(matches!(
            relate_checkpoint(db, &mut error_json),
            relate_status::RELATE_ERROR
        ));
        assert!(
            error_message(error_json).contains("read-only"),
            "the read-only refusal crosses the checkpoint's channel"
        );
    }
}

/// The refusals of the bytes open, each on the call's own error channel
/// (ADR-0502 §2): the boundary's NULL rules (a NULL buffer with bytes to
/// read, a NULL out-param) report the internal stage, and the engine's
/// malformed-source refusals (an empty buffer, bytes that are not a
/// bundle) carry the engine's storage classification — never an empty
/// database.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_open_bytes_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = seed_bundle_bytes(dir.path());
    // SAFETY: test drives the FFI with out-params it owns; no handle is
    // returned by a refusal.
    unsafe {
        let cases: Vec<(&str, *const u8, usize, &str)> = vec![
            ("null buffer with bytes", ptr::null(), 4, "null pointer"),
            ("empty buffer", ptr::null(), 0, "existing database"),
            (
                "not a bundle",
                b"not a bundle".as_ptr(),
                b"not a bundle".len(),
                "bundle",
            ),
        ];
        for (what, ptr_, len, message_part) in cases {
            let mut db: *mut relate_database = ptr::null_mut();
            let mut error_json: *mut c_char = ptr::null_mut();
            assert!(
                matches!(
                    relate_database_open_bytes(ptr_, len, &mut db, &mut error_json),
                    relate_status::RELATE_ERROR
                ),
                "{what} refuses"
            );
            assert!(db.is_null(), "{what}: *out stays NULL");
            assert!(!error_json.is_null(), "{what} fills the out-param");
            let shape = take_error_json(error_json);
            require_message(&shape, what, message_part);
        }

        let mut error_json: *mut c_char = ptr::null_mut();
        assert!(matches!(
            relate_database_open_bytes(
                bytes.as_ptr(),
                bytes.len(),
                ptr::null_mut(),
                &mut error_json
            ),
            relate_status::RELATE_ERROR
        ));
        assert_eq!(
            error_message(error_json),
            "null out pointer",
            "a NULL out-param is a refused call"
        );

        let mut db: *mut relate_database = ptr::null_mut();
        assert!(matches!(
            relate_database_open_bytes(
                b"not a bundle".as_ptr(),
                b"not a bundle".len(),
                &mut db,
                ptr::null_mut()
            ),
            relate_status::RELATE_ERROR
        ));
        assert!(
            db.is_null(),
            "the NULL error out-param opts out only of the detail"
        );
    }
}

/// The durable-target grammar (ADR-0835): the clone publishes the bytes'
/// store into a new destination — a Native directory or a `.rl` bundle,
/// by the destination's suffix — and every destination form is a
/// writable store carrying the source rows.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_clone_from_bytes_creates_a_writable_store() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = seed_bundle_bytes(dir.path());
    let dests = [dir.path().join("clone"), dir.path().join("clone.rl")];
    // SAFETY: test drives the FFI with strings and out-params it owns;
    // the sessions free the handles.
    unsafe {
        for dest_path in &dests {
            let dest = CString::new(dest_path.to_str().unwrap()).unwrap();
            let mut error_json: *mut c_char = ptr::null_mut();
            assert!(
                matches!(
                    relate_database_clone_from_bytes(
                        bytes.as_ptr(),
                        bytes.len(),
                        dest.as_ptr(),
                        &mut error_json
                    ),
                    relate_status::RELATE_OK
                ),
                "clone to {} failed: {}",
                dest_path.display(),
                error_message(error_json)
            );

            let session = Session::open_uri(dest_path.to_str().unwrap());
            let (_, conn) = session.handles();
            let counted = run(conn, "MATCH (n:Seed) RETURN count(n) AS n");
            assert_eq!(
                int_of(cell(counted, 0, 0)),
                1,
                "the source rows answer through {}",
                dest_path.display()
            );
            relate_destroy_result(counted);
            let grown = run(conn, "CREATE (:Grown)");
            assert_eq!(
                relate_result_is_error(grown),
                0,
                "the clone at {} is writable",
                dest_path.display()
            );
            relate_destroy_result(grown);
        }
    }
}

/// The clone's refusals never leave a destination behind (ADR-0835's
/// trust posture): a malformed source and a NULL buffer refuse before
/// the destination is created, an existing destination is refused — not
/// adopted — and `:memory:` is refused as a destination.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_clone_from_bytes_refusals_leave_no_destination() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = seed_bundle_bytes(dir.path());
    let fresh = dir.path().join("fresh");
    let taken = dir.path().join("taken");
    std::fs::write(&taken, b"taken").unwrap();
    let cases: Vec<(*const u8, usize, CString, &str)> = vec![
        (
            b"not a bundle".as_ptr(),
            b"not a bundle".len(),
            CString::new(fresh.to_str().unwrap()).unwrap(),
            "bundle",
        ),
        (
            ptr::null(),
            4,
            CString::new(fresh.to_str().unwrap()).unwrap(),
            "null pointer",
        ),
        (
            bytes.as_ptr(),
            bytes.len(),
            CString::new(taken.to_str().unwrap()).unwrap(),
            "already exists",
        ),
        (
            bytes.as_ptr(),
            bytes.len(),
            CString::new(":memory:").unwrap(),
            "clone destination must be",
        ),
    ];
    // SAFETY: test drives the FFI with strings and out-params it owns; no
    // handle is returned by a refusal.
    unsafe {
        for (ptr_, len, dest, message_part) in cases {
            let mut error_json: *mut c_char = ptr::null_mut();
            assert!(matches!(
                relate_database_clone_from_bytes(ptr_, len, dest.as_ptr(), &mut error_json),
                relate_status::RELATE_ERROR
            ));
            let shape = take_error_json(error_json);
            require_message(&shape, "clone refusal", message_part);
        }
        assert!(
            !dir.path().join("fresh").exists(),
            "a refused clone never creates the destination"
        );
        assert_eq!(
            std::fs::read(&taken).unwrap(),
            b"taken",
            "the existing destination is refused, not adopted"
        );

        let mut error_json: *mut c_char = ptr::null_mut();
        assert!(matches!(
            relate_database_clone_from_bytes(
                bytes.as_ptr(),
                bytes.len(),
                ptr::null(),
                &mut error_json
            ),
            relate_status::RELATE_ERROR
        ));
        assert_eq!(
            error_message(error_json),
            "null pointer",
            "a NULL destination is a refused call"
        );
    }
}
