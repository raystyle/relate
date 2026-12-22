//! ADR-0890's create-mode entry point: the enum's pinned ABI values,
//! the two typed refusals on the error channel, and the create-only
//! adopt-only round trip.

use crate::abi::relate_status;
use crate::support::take_error_json;
use crate::tabular::{
    relate_database_close, relate_database_open_with_create, CREATE_IF_MISSING, CREATE_MUST_EXIST,
    CREATE_MUST_NOT_EXIST,
};
use std::ffi::CString;
use std::os::raw::c_char;
use std::ptr;

/// `matches!` against the two status variants — `relate_status` carries
/// no `PartialEq`.
fn ok(status: relate_status) -> bool {
    matches!(status, relate_status::RELATE_OK)
}

/// The open's outcome: the status plus, on failure, the parsed error
/// shape.
unsafe fn open_with_create(
    uri: &CString,
    mode: i32,
) -> (
    relate_status,
    Option<serde_json::Value>,
    *mut crate::tabular::relate_database,
) {
    let mut db: *mut crate::tabular::relate_database = ptr::null_mut();
    let mut error: *mut c_char = ptr::null_mut();
    // SAFETY: the test drives the FFI with a C string and out-params it
    // owns.
    let status =
        unsafe { relate_database_open_with_create(uri.as_ptr(), mode, &mut db, &mut error) };
    let shape = if error.is_null() {
        None
    } else {
        // SAFETY: the error string out-param this test owns and just
        // filled.
        Some(unsafe { take_error_json(error) })
    };
    (status, shape, db)
}

/// The values are the ABI contract (explicit, so the ABI never depends
/// on declaration order — the header's enum spells them in C): a
/// pinned test, not a derived fact.
#[test]
fn create_mode_values_are_the_abi_contract() {
    assert_eq!(CREATE_IF_MISSING, 0);
    assert_eq!(CREATE_MUST_EXIST, 1);
    assert_eq!(CREATE_MUST_NOT_EXIST, 2);
}

#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn create_mode_entry_point_serves_both_refusals_and_the_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let uri = CString::new(dir.path().join("ffi_create.rl").to_str().unwrap()).unwrap();

    // SAFETY: every call below runs under the test's own handles.
    unsafe {
        // The create-only open wins once…
        let (status, shape, db) = open_with_create(&uri, CREATE_MUST_NOT_EXIST);
        assert!(ok(status), "expected RELATE_OK, shape: {shape:?}");
        assert!(!db.is_null());
        relate_database_close(db);

        // …and refuses the second time with the typed kind.
        let (status, shape, db) = open_with_create(&uri, CREATE_MUST_NOT_EXIST);
        assert!(matches!(status, relate_status::RELATE_ERROR));
        assert!(db.is_null());
        let shape = shape.unwrap();
        assert_eq!(shape["kind"], "StoreAlreadyExists", "{shape}");
        assert!(
            shape["message"]
                .as_str()
                .unwrap()
                .contains("destination already exists"),
            "{shape}"
        );

        // The existing store opens under `MustExist`.
        let (status, shape, db) = open_with_create(&uri, CREATE_MUST_EXIST);
        assert!(ok(status), "expected RELATE_OK, shape: {shape:?}");
        relate_database_close(db);

        // A deleted store is refused as not found, never recreated.
        std::fs::remove_file(dir.path().join("ffi_create.rl")).unwrap();
        let (status, shape, db) = open_with_create(&uri, CREATE_MUST_EXIST);
        assert!(matches!(status, relate_status::RELATE_ERROR));
        assert!(db.is_null());
        let shape = shape.unwrap();
        assert_eq!(shape["kind"], "StoreNotFound", "{shape}");
        assert!(
            shape["message"]
                .as_str()
                .unwrap()
                .contains("store not found"),
            "{shape}"
        );
        assert!(!dir.path().join("ffi_create.rl").exists());

        // An unknown enum value is a refused call, never a default.
        let (status, shape, db) = open_with_create(&uri, CREATE_IF_MISSING);
        assert!(ok(status), "expected RELATE_OK, shape: {shape:?}");
        relate_database_close(db);
        std::fs::remove_file(dir.path().join("ffi_create.rl")).unwrap();
        let (status, shape, db) = open_with_create(&uri, 7);
        assert!(matches!(status, relate_status::RELATE_ERROR));
        assert!(db.is_null());
        let shape = shape.unwrap();
        assert_eq!(shape["kind"], "InternalError", "{shape}");
        assert!(
            shape["message"]
                .as_str()
                .unwrap()
                .contains("unknown relate_create_mode value 7"),
            "{shape}"
        );
        assert!(
            !dir.path().join("ffi_create.rl").exists(),
            "the refused call created nothing"
        );
    }
}
