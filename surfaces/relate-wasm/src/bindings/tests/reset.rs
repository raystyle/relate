//! Reset and handle-state transition pins (`Memory`, `Opfs`, `Fixed`,
//! `FailedReset`) split from `bindings/tests.rs` beside `surrogate`.

use std::sync::Arc;

use js_sys::JsString;
use relate::{CreateMode, OpenMode, OpenOptions};
use wasm_bindgen_test::wasm_bindgen_test;

use super::super::handle::{
    OpenBacking, Resettable, Source, FAILED_RESET_REFUSAL, READ_ONLY_REFUSAL,
};
use super::{
    assert_depth_survives_reset, assert_names, assert_statement_times_out, envelope_error,
    envelope_of, live_handle, memory_handle, refusal_names, FIXTURE,
};
use crate::bindings::RelateDb;
use crate::opfs::fake::Pool;

fn assert_read_only_refuses_reset(handle: &mut RelateDb, query: &str, column: &str, expected: i64) {
    assert!(matches!(
        handle.state.borrow().source(),
        Some(Source::Fixed)
    ));
    refusal_names(handle.reset(), READ_ONLY_REFUSAL);
    assert!(matches!(
        handle.state.borrow().source(),
        Some(Source::Fixed)
    ));
    let read = envelope_of(&handle.execute(JsString::from(query), None, None));
    assert_eq!(read["rows"][0][column], expected);
}

#[wasm_bindgen_test]
fn a_failed_reset_parks_the_handle_where_writes_fail_closed() {
    let pool = Pool::new(8);
    let vfs = Arc::new(pool.open());
    let handle = live_handle(OpenBacking::Opfs(Arc::clone(&vfs)), OpenOptions::default());
    assert!(matches!(
        handle.state.borrow().source(),
        Some(Source::Resettable(Resettable::Opfs { .. }))
    ));

    pool.fail_wipe();
    assert!(handle.reset().is_err(), "the refused flush fails the reset");
    assert!(handle.state.borrow().source().is_none());

    let write = envelope_of(&handle.execute(JsString::from("CREATE (:NeverLanded)"), None, None));
    assert_names(envelope_error(&write), &[FAILED_RESET_REFUSAL]);

    let read = envelope_of(&handle.execute(JsString::from("RETURN 1 AS n"), None, None));
    assert_names(envelope_error(&read), &[FAILED_RESET_REFUSAL]);

    let classified = envelope_of(&handle.classify(JsString::from("RETURN 1"), None));
    assert_names(envelope_error(&classified), &[FAILED_RESET_REFUSAL]);

    let scripted = handle.execute_script(JsString::from("RETURN 1; RETURN 2"), None);
    assert_eq!(scripted.len(), 1);
    assert_names(
        envelope_error(&envelope_of(&scripted[0])),
        &[FAILED_RESET_REFUSAL],
    );

    refusal_names(handle.begin(), FAILED_RESET_REFUSAL);
    refusal_names(handle.commit(), FAILED_RESET_REFUSAL);
    refusal_names(handle.rollback(), FAILED_RESET_REFUSAL);
    refusal_names(
        handle.set_statement_timeout(Some(10.0)),
        FAILED_RESET_REFUSAL,
    );
    refusal_names(handle.set_cancel_signal(None), FAILED_RESET_REFUSAL);
    refusal_names(handle.reset(), FAILED_RESET_REFUSAL);
}

#[wasm_bindgen_test]
fn an_opfs_reset_wipes_the_pool_and_keeps_options_and_timeout() {
    let pool = Pool::new(8);
    let vfs = Arc::new(pool.open());
    let options = OpenOptions {
        max_traversal_depth: Some(700),
        create: CreateMode::MustNotExist,
        ..OpenOptions::default()
    };
    let mut handle = live_handle(OpenBacking::Opfs(Arc::clone(&vfs)), options);
    assert!(matches!(
        handle.state.borrow().source(),
        Some(Source::Resettable(Resettable::Opfs { .. }))
    ));

    handle.execute(JsString::from("CREATE (:Before)"), None, None);
    handle.begin().unwrap();
    handle.execute(JsString::from("CREATE (:Uncommitted)"), None, None);
    handle.set_statement_timeout(Some(50.0)).unwrap();

    handle.reset().unwrap();
    assert!(matches!(
        handle.state.borrow().source(),
        Some(Source::Resettable(Resettable::Opfs { .. }))
    ));

    let count =
        envelope_of(&handle.execute(JsString::from("MATCH (n) RETURN count(n) AS c"), None, None));
    assert_eq!(count["rows"][0]["c"], 0);

    assert_depth_survives_reset(&mut handle);
    assert_statement_times_out(&mut handle);

    handle.set_statement_timeout(None).unwrap();
    let created = envelope_of(&handle.execute(JsString::from("CREATE (:After)"), None, None));
    assert!(
        created["error"].is_null(),
        "post-reset write landed: {created}"
    );
}

#[wasm_bindgen_test]
fn a_reset_write_is_durable_and_the_pre_reset_row_is_gone() {
    let pool = Pool::new(8);
    {
        let handle = live_handle(
            OpenBacking::Opfs(Arc::new(pool.open())),
            OpenOptions::default(),
        );
        handle.execute(JsString::from("CREATE (:Before)"), None, None);
        handle.reset().unwrap();
        let created = envelope_of(&handle.execute(JsString::from("CREATE (:After)"), None, None));
        assert!(created["error"].is_null(), "post-reset write: {created}");
    }

    let reopened = live_handle(
        OpenBacking::Opfs(Arc::new(pool.open())),
        OpenOptions::default(),
    );
    let after = envelope_of(&reopened.execute(
        JsString::from("MATCH (n:After) RETURN count(n) AS c"),
        None,
        None,
    ));
    assert_eq!(after["rows"][0]["c"], 1);
    let before = envelope_of(&reopened.execute(
        JsString::from("MATCH (n:Before) RETURN count(n) AS c"),
        None,
        None,
    ));
    assert_eq!(before["rows"][0]["c"], 0);
}

#[wasm_bindgen_test]
fn read_only_handles_refuse_reset_and_stay_usable() {
    let mut mem = RelateDb::new(Some(true), None, None).unwrap();
    assert_read_only_refuses_reset(&mut mem, "RETURN 1 AS n", "n", 1);

    let mut bundle = RelateDb::open_bundle(FIXTURE, None, None).unwrap();
    assert_read_only_refuses_reset(
        &mut bundle,
        "MATCH (n:Tracked) RETURN count(n) AS c",
        "c",
        1,
    );

    let pool = Pool::new(8);
    {
        let writer = live_handle(
            OpenBacking::Opfs(Arc::new(pool.open())),
            OpenOptions::default(),
        );
        writer.execute(JsString::from("CREATE (:Kept)"), None, None);
    }
    let mut opfs_ro = live_handle(
        OpenBacking::Opfs(Arc::new(pool.open())),
        OpenOptions::with_mode(OpenMode::ReadOnly),
    );
    assert_read_only_refuses_reset(&mut opfs_ro, "MATCH (n:Kept) RETURN count(n) AS c", "c", 1);
}

#[wasm_bindgen_test]
fn a_memory_reset_keeps_open_options() {
    let mut handle = memory_handle(OpenOptions {
        max_traversal_depth: Some(700),
        ..OpenOptions::default()
    });
    assert!(matches!(
        handle.state.borrow().source(),
        Some(Source::Resettable(Resettable::Memory(_)))
    ));
    handle.reset().unwrap();
    assert!(matches!(
        handle.state.borrow().source(),
        Some(Source::Resettable(Resettable::Memory(_)))
    ));
    assert_depth_survives_reset(&mut handle);
}

#[wasm_bindgen_test]
fn a_memory_database_reset_returns_a_fresh_writable_memory_database() {
    let handle = memory_handle(OpenOptions::default());
    handle.reset().unwrap();
    let created = envelope_of(&handle.execute(JsString::from("CREATE (:Landed)"), None, None));
    assert!(
        created["error"].is_null(),
        "the fresh memory database is writable: {created}"
    );
    let found = envelope_of(&handle.execute(
        JsString::from("MATCH (n:Landed) RETURN count(n) AS c"),
        None,
        None,
    ));
    assert_eq!(found["rows"][0]["c"], 1, "the write landed: {found}");
}

#[wasm_bindgen_test]
fn a_reset_keeps_the_statement_timeout() {
    let mut handle = memory_handle(OpenOptions::default());
    handle.set_statement_timeout(Some(50.0)).unwrap();
    handle.reset().unwrap();
    assert_statement_times_out(&mut handle);
}

#[wasm_bindgen_test]
fn a_reset_discards_an_open_transaction() {
    let handle = memory_handle(OpenOptions::default());
    handle.begin().unwrap();
    handle.execute(JsString::from("CREATE (:Gone)"), None, None);
    handle.reset().unwrap();
    let count = envelope_of(&handle.execute(
        JsString::from("MATCH (n:Gone) RETURN count(n) AS c"),
        None,
        None,
    ));
    assert_eq!(
        count["rows"][0]["c"], 0,
        "the transaction died with the connection"
    );
}
