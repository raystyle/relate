//! End-to-end: the markdown store's commit-gate admission (ADR-0837,
//! ADR-0875, ADR-0877) — a label-less node never commits, so failed
//! statements, transactions and batches leave no ghost nodes behind and
//! every later checkpoint stays clean.

use crate::common;

use relate::SnapshotCodecKind;
use relate::{Connection, Database, Value};

use common::rows::{assert_rejected, row};
use common::store::opts;

fn markdown_store(uri: &str) -> (Database, Connection) {
    let db = Database::open_with(uri, opts(SnapshotCodecKind::Markdown)).unwrap();
    let conn = db.connect().unwrap();
    (db, conn)
}

fn assert_reopened(uri: &str, query: &str, expected: Vec<Value>) {
    let (_db, mut conn) = markdown_store(uri);
    assert_eq!(row(&mut conn, query), expected);
}

#[test]
fn a_label_less_create_refuses_at_commit_and_never_reaches_the_wal() {
    let dir = tempfile::tempdir().unwrap();
    let uri = relate_test_support::uri(dir.path());
    {
        let (db, mut conn) = markdown_store(uri);
        let error = assert_rejected(&mut conn, "CREATE (n)", "node 1 has no label");
        assert!(
            error
                .to_string()
                .contains("the markdown vault requires at least one label per node"),
            "{error}"
        );
        assert_eq!(
            row(&mut conn, "MATCH (n) RETURN count(n) AS n"),
            vec![Value::Int(0)]
        );
        db.checkpoint().unwrap();
    }
    assert_reopened(uri, "MATCH (n) RETURN count(n) AS n", vec![Value::Int(0)]);
}

#[test]
fn a_bare_variable_in_a_create_pattern_is_refused_like_a_label_less_create() {
    let dir = tempfile::tempdir().unwrap();
    let uri = relate_test_support::uri(dir.path());
    {
        let (_db, mut conn) = markdown_store(uri);
        assert_rejected(
            &mut conn,
            "CREATE (b:Y {name: 'two'})-[:R]->(ghost)",
            "has no label",
        );
        assert_eq!(
            row(&mut conn, "MATCH (n) RETURN count(n) AS n"),
            vec![Value::Int(0)]
        );
    }
    assert_reopened(uri, "MATCH (n) RETURN count(n) AS n", vec![Value::Int(0)]);
}

#[test]
fn removing_the_last_label_refuses_at_commit() {
    let dir = tempfile::tempdir().unwrap();
    let uri = relate_test_support::uri(dir.path());
    {
        let (_db, mut conn) = markdown_store(uri);
        conn.query("CREATE (:X {name: 'one'})").unwrap();
        assert_rejected(&mut conn, "MATCH (n:X) REMOVE n:X", "has no label");
        assert_eq!(
            row(&mut conn, "MATCH (n:X) RETURN count(n) AS n"),
            vec![Value::Int(1)]
        );
    }
    assert_reopened(uri, "MATCH (n:X) RETURN count(n) AS n", vec![Value::Int(1)]);
}

#[test]
fn a_created_node_labeled_in_the_same_statement_commits() {
    let dir = tempfile::tempdir().unwrap();
    let uri = relate_test_support::uri(dir.path());
    let (db, mut conn) = markdown_store(uri);
    conn.query("CREATE (n {name: 'wired'}) SET n:Thing")
        .unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (n:Thing) RETURN count(n) AS n"),
        vec![Value::Int(1)]
    );
    db.checkpoint().unwrap();
    assert!(dir.path().join("Thing").join("wired.md").exists());
}

#[test]
fn a_failed_transaction_and_in_transactions_batch_leave_no_ghost_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let uri = relate_test_support::uri(dir.path());
    {
        let (db, mut conn) = markdown_store(uri);

        conn.begin().unwrap();
        conn.query("CREATE (:N {name: 'tx-prefix'})").unwrap();
        conn.query("CREATE (ghost)").unwrap();
        let err = conn
            .commit()
            .expect_err("commit must refuse label-less node");
        assert!(err.to_string().contains("has no label"), "{err}");
        assert_eq!(
            row(&mut conn, "MATCH (n) RETURN count(n) AS n"),
            vec![Value::Int(0)]
        );

        let err = conn
            .query(
                "UNWIND [1, 2] AS i \
                 CALL (i) { \
                   FOREACH (_ IN CASE WHEN i = 1 THEN [1] ELSE [] END | CREATE (:N {name: 'batch-1'})) \
                   FOREACH (_ IN CASE WHEN i = 2 THEN [1] ELSE [] END | CREATE (g)) \
                 } IN TRANSACTIONS OF 1 ROW",
            )
            .unwrap_err();
        assert!(err.to_string().contains("has no label"), "{err}");

        conn.begin_write_batch();
        conn.query("CREATE (:N {name: 'batch-ok'})").unwrap();
        assert_rejected(&mut conn, "CREATE (ghost)", "has no label");
        conn.commit_write_batch().unwrap();

        db.checkpoint().unwrap();
    }
    assert_reopened(
        uri,
        "MATCH (n) RETURN count(n) AS total, count(CASE WHEN size(labels(n)) = 0 THEN 1 END) AS ghosts",
        vec![Value::Int(2), Value::Int(0)],
    );
}

#[test]
fn a_label_less_create_on_a_non_markdown_store_still_commits() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (n)").unwrap();
    assert_eq!(
        row(&mut conn, "MATCH (n) RETURN count(n) AS n"),
        vec![Value::Int(1)]
    );
}
