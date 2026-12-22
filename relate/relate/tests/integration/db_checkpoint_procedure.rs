//! `CALL db.checkpoint()` (ADR-0557): the listed procedure forces the
//! explicit checkpoint and yields `(success, message)`. It is admitted only
//! as the whole statement, outside an explicit transaction and not under the
//! READ access mode; a read-only handle refuses it like `Database::checkpoint`.

use crate::common;

use relate::{AccessMode, Database, Value};

use common::fixtures::connection;
use common::rows::err_text;

fn store() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db").to_str().unwrap().to_string();
    (dir, path)
}

/// The call publishes a snapshot over the committed WAL and answers its
/// declared columns; the data survives a reopen.
#[test]
fn the_call_checkpoints_a_durable_store_and_yields_its_row() {
    let (_dir, path) = store();
    {
        let db = Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("CREATE (:Person {name: 'Ann'})").unwrap();
        let before = db.snapshot_data_bytes().unwrap();
        let result = conn
            .query("CALL db.checkpoint() YIELD success, message")
            .unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0][0], Value::Bool(true));
        assert!(matches!(&result.rows[0][1], Value::String(m) if !m.is_empty()));
        assert!(
            db.snapshot_data_bytes().unwrap() > before,
            "the call wrote a snapshot"
        );
    }
    let db = Database::open(&path).unwrap();
    let result = db
        .connect()
        .unwrap()
        .query("MATCH (p:Person) RETURN p.name AS name")
        .unwrap();
    assert_eq!(result.rows[0][0], Value::String("Ann".into()));
}

/// The bare standalone form works and the in-memory store answers too
/// (the checkpoint recycles only, ADR-0105).
#[test]
fn the_bare_call_answers_on_an_in_memory_store() {
    let mut conn = connection();
    let result = conn.query("CALL db.checkpoint()").unwrap();
    assert_eq!(result.rows[0][0], Value::Bool(true));
}

/// EXPLAIN plans the call without running it: no checkpoint happens.
#[test]
fn explain_does_not_checkpoint() {
    let (_dir, path) = store();
    let db = Database::open(&path).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:N)").unwrap();
    let before = db.snapshot_data_bytes().unwrap();
    conn.query("EXPLAIN CALL db.checkpoint()").unwrap();
    assert_eq!(db.snapshot_data_bytes().unwrap(), before);
}

/// An in-query position is refused: the statement's rows could never wait
/// for the checkpoint the call names.
#[test]
fn an_in_query_call_is_refused() {
    let mut conn = connection();
    let error = err_text(
        conn.query("UNWIND [1] AS x CALL db.checkpoint() YIELD success RETURN x, success"),
    );
    assert!(error.contains("standalone statement"), "{error}");
}

/// An explicit transaction refuses it: a checkpoint cannot publish an
/// uncommitted overlay.
#[test]
fn an_explicit_transaction_refuses_it() {
    let mut conn = connection();
    conn.begin().unwrap();
    let error = err_text(conn.query("CALL db.checkpoint()"));
    assert!(error.contains("explicit transaction"), "{error}");
    conn.rollback().unwrap();
}

/// The READ access mode refuses it: the call writes the store's files.
#[test]
fn the_read_access_mode_refuses_it() {
    let mut conn = connection();
    conn.set_access_mode(AccessMode::Read);
    let error = err_text(conn.query("CALL db.checkpoint()"));
    assert!(error.to_lowercase().contains("read"), "{error}");
}

/// A read-only handle refuses it with `Database::checkpoint`'s own error.
#[test]
fn a_read_only_handle_refuses_it() {
    let (_dir, path) = store();
    {
        let db = Database::open(&path).unwrap();
        db.connect().unwrap().query("CREATE (:N)").unwrap();
        db.checkpoint().unwrap();
    }
    let db = Database::open_read_only(&path).unwrap();
    let expected = err_text(db.checkpoint());
    let got = err_text(db.connect().unwrap().query("CALL db.checkpoint()"));
    assert_eq!(got, expected);
}

/// The call classifies as a write, so a read-classified surface gate (the
/// MCP `read_cypher` tool keys on the query type) refuses it.
#[test]
fn the_call_is_classified_as_a_write() {
    let mut conn = connection();
    let result = conn
        .classify("CALL db.checkpoint()", std::collections::BTreeMap::new())
        .unwrap();
    assert_ne!(result.header.query_type, relate::QueryType::Read);
}

/// The call is no graph write attempt: the statement's effect records none,
/// so a surface prints no "changed nothing" note for a durability flush.
#[test]
fn the_call_records_no_graph_write_attempt() {
    let mut conn = connection();
    let result = conn.query("CALL db.checkpoint()").unwrap();
    assert!(!result.effect.attempted());
}
