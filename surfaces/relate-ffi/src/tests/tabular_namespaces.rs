use crate::abi::relate_status;
use crate::result::*;
use crate::support::{
    assert_database_not_found, cell, open_memory_db, run, str_of, take_error_json, Session,
};
use crate::tabular::*;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

/// `relate_connect_namespace` opens a connection in the named fixed
/// namespace (ADR-0117 §3); an unknown name fails with CE's
/// `DatabaseNotFound` classification on the error channel. A hidden
/// namespace (ADR-0830) fails exactly like an unknown name — under the
/// `ontology` opt-in too, which never makes it visible.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_connect_namespace_selects_fixed_namespace() {
    relate_test_support::preview::preview_ontology();
    let sys = CString::new("system").unwrap();
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns.
    unsafe {
        let db = open_memory_db();

        let mut conn: *mut relate_connection = ptr::null_mut();
        assert!(matches!(
            relate_connect_namespace(db, sys.as_ptr(), &mut conn, ptr::null_mut()),
            relate_status::RELATE_OK
        ));
        assert!(!conn.is_null());
        // The administration set runs there (ADR-0116 §2): SHOW DATABASES
        // lists exactly the two listed namespaces.
        let result = run(conn, "SHOW DATABASES");
        assert_eq!(relate_row_count(result), 2);
        assert_eq!(str_of(cell(result, 0, 0)), "neo4j");
        assert_eq!(str_of(cell(result, 1, 0)), "system");
        let ns = CStr::from_ptr(relate_result_namespace(result))
            .to_str()
            .unwrap();
        assert_eq!(ns, "system");
        relate_destroy_result(result);
        relate_disconnect(conn);

        // Unknown and hidden names: RELATE_ERROR, NULL out-param, the CE
        // classification on the error channel.
        for name in ["movies", "system_ontologies", "SYSTEM_ONTOLOGIES"] {
            let c_name = CString::new(name).unwrap();
            let mut conn: *mut relate_connection = ptr::null_mut();
            let mut error_json: *mut c_char = ptr::null_mut();
            let status = relate_connect_namespace(db, c_name.as_ptr(), &mut conn, &mut error_json);
            assert!(matches!(status, relate_status::RELATE_ERROR), "{name}");
            assert!(conn.is_null(), "out-param must be NULL after an error");
            assert_database_not_found(&take_error_json(error_json), name);
        }

        relate_database_close(db);
    }
}

/// Namespace names match case-insensitively (ADR-0117 §3).
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_connect_namespace_is_case_insensitive() {
    let upper = CString::new("SYSTEM").unwrap();
    let mut conn: *mut relate_connection = ptr::null_mut();
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns.
    unsafe {
        let db = open_memory_db();
        assert!(matches!(
            relate_connect_namespace(db, upper.as_ptr(), &mut conn, ptr::null_mut()),
            relate_status::RELATE_OK
        ));
        relate_disconnect(conn);
        relate_database_close(db);
    }
}

/// A NULL name selects the default `neo4j` namespace (ADR-0220):
/// `relate_connect_namespace` is the one connect entry point.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_connect_namespace_null_name_selects_default() {
    // SAFETY: test drives the FFI with handles it owns; the NULL name is
    // the contract under test.
    unsafe {
        let db = open_memory_db();
        let mut conn: *mut relate_connection = ptr::null_mut();
        assert!(matches!(
            relate_connect_namespace(db, ptr::null(), &mut conn, ptr::null_mut()),
            relate_status::RELATE_OK
        ));
        assert!(!conn.is_null());
        // The NULL-name connection runs in "neo4j": the statement's resolved
        // namespace metadata reports it.
        let result = run(conn, "MATCH (n) RETURN count(n) AS n");
        let ns = CStr::from_ptr(relate_result_namespace(result))
            .to_str()
            .unwrap();
        assert_eq!(ns, "neo4j");
        relate_destroy_result(result);
        relate_disconnect(conn);
        relate_database_close(db);
    }
}

/// `relate_conn_set_namespace` switches the session namespace between
/// transactions; while an explicit transaction is open it fails with the
/// stable CE text (ADR-0117 §2/§3) on the call's error channel.
#[test]
#[expect(clippy::multiple_unsafe_ops_per_block, reason = "one pointer contract")]
fn ffi_conn_set_namespace_between_transactions() {
    let neo4j = CString::new("neo4j").unwrap();
    let sys = CString::new("system").unwrap();
    let unknown = CString::new("movies").unwrap();
    let hidden = CString::new("system_ontologies").unwrap();
    // SAFETY: test drives the FFI with handles, strings and out-params it
    // owns.
    unsafe {
        let session = Session::open();
        let (_, conn) = session.handles();

        // Between transactions: succeeds.
        assert!(matches!(
            relate_conn_set_namespace(conn, sys.as_ptr(), ptr::null_mut()),
            relate_status::RELATE_OK
        ));
        assert!(matches!(
            relate_conn_set_namespace(conn, neo4j.as_ptr(), ptr::null_mut()),
            relate_status::RELATE_OK
        ));

        // Inside an open transaction: fails with the stable text.
        assert!(matches!(
            relate_conn_begin(conn, ptr::null_mut()),
            relate_status::RELATE_OK
        ));
        let mut error_json: *mut c_char = ptr::null_mut();
        let status = relate_conn_set_namespace(conn, sys.as_ptr(), &mut error_json);
        assert!(matches!(status, relate_status::RELATE_ERROR));
        let shape = CStr::from_ptr(error_json).to_str().unwrap();
        let shape: serde_json::Value = serde_json::from_str(shape).unwrap();
        crate::relate_free_string(error_json);
        assert!(
            shape["message"].as_str().is_some_and(
                |m| m.ends_with("Cannot change the namespace while a transaction is open.")
            ),
            "error shape: {shape}"
        );
        assert!(matches!(
            relate_conn_rollback(conn, ptr::null_mut()),
            relate_status::RELATE_OK
        ));

        // Unknown and hidden (ADR-0830) names: CE DatabaseNotFound
        // classification.
        for name in [unknown.as_c_str(), hidden.as_c_str()] {
            let mut error_json: *mut c_char = ptr::null_mut();
            let status = relate_conn_set_namespace(conn, name.as_ptr(), &mut error_json);
            assert!(matches!(status, relate_status::RELATE_ERROR));
            assert_database_not_found(&take_error_json(error_json), name.to_str().unwrap());
        }

        // A NULL name fails without being dereferenced.
        let status = relate_conn_set_namespace(conn, ptr::null(), ptr::null_mut());
        assert!(matches!(status, relate_status::RELATE_ERROR));
    }
}
