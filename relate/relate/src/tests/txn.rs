use crate::{CapacityKind, Database, Error, Value};

#[test]
fn explicit_txn_read_your_writes_and_isolation() {
    let db = Database::open(":memory:").unwrap();
    let mut w = db.connect().unwrap();
    let mut r = db.connect().unwrap();
    w.begin().unwrap();
    w.query("CREATE (n:Person {name: 'Ada'})").unwrap();
    let seen = w.query("MATCH (n:Person) RETURN n.name AS name").unwrap();
    assert_eq!(seen.rows[0][0].as_string(), Some("Ada"));
    let other = r.query("MATCH (n:Person) RETURN n.name AS name").unwrap();
    assert!(other.rows.is_empty());
    w.commit().unwrap();
    assert!(!w.in_transaction());
    let after = r.query("MATCH (n:Person) RETURN n.name AS name").unwrap();
    assert_eq!(after.rows[0][0].as_string(), Some("Ada"));
}

#[test]
fn explicit_txn_rollback_discards_writes() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.begin().unwrap();
    c.query("CREATE (n:Person {name: 'Ada'})").unwrap();
    c.rollback().unwrap();
    assert!(!c.in_transaction());
    let r = c.query("MATCH (n:Person) RETURN count(n) AS n").unwrap();
    assert_eq!(r.rows[0][0], Value::Int(0));
}

#[test]
fn explicit_txn_drop_is_rollback() {
    let db = Database::open(":memory:").unwrap();
    {
        let mut c = db.connect().unwrap();
        c.begin().unwrap();
        c.query("CREATE (n:Person {name: 'Ada'})").unwrap();
    }
    let mut c = db.connect().unwrap();
    let r = c.query("MATCH (n:Person) RETURN count(n) AS n").unwrap();
    assert_eq!(r.rows[0][0], Value::Int(0));
}

#[test]
fn explicit_txn_uncommitted_not_durable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_str().unwrap();
    {
        let db = Database::open(path).unwrap();
        let mut c = db.connect().unwrap();
        c.begin().unwrap();
        c.query("CREATE (n:Person {name: 'Ada'})").unwrap();
        db.leak_without_checkpoint();
    }
    let db = Database::open(path).unwrap();
    let mut c = db.connect().unwrap();
    let r = c.query("MATCH (n:Person) RETURN count(n) AS n").unwrap();
    assert_eq!(r.rows[0][0], Value::Int(0));
}

/// ADR-0570: a statement carrying `CALL { … } IN TRANSACTIONS` owns its
/// batch commits, so an open explicit transaction refuses it — live Neo4j
/// 2026.10.1 raises GQLSTATUS 25N17 (`TransactionStartFailed`). The same
/// statement runs in an implicit transaction.
#[test]
fn call_in_transactions_is_refused_inside_an_explicit_transaction() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    let statement = "UNWIND range(1, 3) AS i WITH [toString(i)] AS line \
                     CALL { CREATE (n) RETURN n } IN TRANSACTIONS RETURN n";
    c.query(statement).unwrap();
    c.begin().unwrap();
    let err = c.query(statement).unwrap_err();
    assert!(
        err.to_string()
            .contains("can only be executed in an implicit transaction"),
        "{err}"
    );
    // The refused statement leaves the transaction open and rollback-able.
    c.rollback().unwrap();
}

#[test]
fn explicit_txn_nested_begin_and_commit_without_begin() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    assert_eq!(
        c.commit().unwrap_err().to_string(),
        "semantic error: no transaction"
    );
    assert_eq!(
        c.rollback().unwrap_err().to_string(),
        "semantic error: no transaction"
    );
    c.begin().unwrap();
    assert_eq!(
        c.begin().unwrap_err().to_string(),
        "semantic error: already in a transaction"
    );
    c.rollback().unwrap();
}

#[test]
fn explicit_txn_failed_requires_rollback() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.begin().unwrap();
    c.query("CREATE (n:Person {name: 'Ada'})").unwrap();
    assert!(c.query("RETURN nosuchvar").is_err());
    assert!(c.in_transaction());
    match c.query("MATCH (n:Person) RETURN n") {
        Ok(_) => panic!("expected failed transaction"),
        Err(e) => assert_eq!(
            e.to_string(),
            "semantic error: transaction failed; rollback required"
        ),
    }
    assert_eq!(
        c.commit().unwrap_err().to_string(),
        "semantic error: transaction failed; rollback required"
    );
    c.rollback().unwrap();
    let r = c.query("MATCH (n:Person) RETURN count(n) AS n").unwrap();
    assert_eq!(r.rows[0][0], Value::Int(0));
}

fn count_kept_and_partial(conn: &mut crate::Connection) -> [i64; 2] {
    ["Kept", "Partial"].map(|label| {
        let r = conn
            .query(&format!("MATCH (n:{label}) RETURN count(n) AS n"))
            .unwrap();
        match r.rows[0][0] {
            Value::Int(n) => n,
            ref other => panic!("count was not an integer: {other:?}"),
        }
    })
}

#[test]
fn explicit_txn_statement_failing_mid_write_discards_the_whole_transaction() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    let mut other = db.connect().unwrap();
    c.begin().unwrap();
    c.query("CREATE (:Kept {v: 1})").unwrap();
    // The third row divides by zero after the first two rows were created.
    assert!(c
        .query("UNWIND [2, 1, 0] AS x CREATE (:Partial {v: 10 / x})")
        .is_err());
    assert!(c.in_transaction());
    // Neither the earlier write nor the statement's partial rows are
    // visible to another connection while the transaction is open.
    assert_eq!(count_kept_and_partial(&mut other), [0, 0], "leaked");
    assert_eq!(
        c.commit().unwrap_err().to_string(),
        "semantic error: transaction failed; rollback required"
    );
    c.rollback().unwrap();
    assert_eq!(count_kept_and_partial(&mut c), [0, 0], "survived");
    assert_eq!(count_kept_and_partial(&mut other), [0, 0], "survived");
}

#[test]
fn explicit_txn_read_only_commit_is_noop() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.query("CREATE (n:Person {name: 'Ada'})").unwrap();
    c.begin().unwrap();
    let r = c.query("MATCH (n:Person) RETURN n.name AS name").unwrap();
    assert_eq!(r.rows[0][0].as_string(), Some("Ada"));
    c.commit().unwrap();
    assert!(!c.in_transaction());
}

#[test]
fn explicit_txn_conflict_at_commit() {
    let db = Database::open(":memory:").unwrap();
    {
        let mut c = db.connect().unwrap();
        c.query("CREATE (n:Person {name: 'Ada', n: 0})").unwrap();
    }
    let mut a = db.connect().unwrap();
    let mut b = db.connect().unwrap();
    a.begin().unwrap();
    b.begin().unwrap();
    a.query("MATCH (n:Person {name: 'Ada'}) SET n.n = 1")
        .unwrap();
    b.query("MATCH (n:Person {name: 'Ada'}) SET n.n = 2")
        .unwrap();
    a.commit().unwrap();
    assert!(matches!(b.commit(), Err(Error::Conflict)));
    assert!(!b.in_transaction());
    let mut c = db.connect().unwrap();
    let r = c.query("MATCH (n:Person) RETURN n.n AS n").unwrap();
    assert_eq!(r.rows[0][0], Value::Int(1));
}
#[test]
fn named_index_in_explicit_txn() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.begin().unwrap();
    c.query("CREATE INDEX person_name FOR (n:Person) ON (n.name)")
        .unwrap();
    let shown = c
        .query("SHOW INDEXES YIELD name WHERE name = 'person_name' RETURN name")
        .unwrap();
    assert_eq!(shown.rows[0][0].as_string(), Some("person_name"));
    c.commit().unwrap();
    let mut other = db.connect().unwrap();
    assert_eq!(
        other
            .query("SHOW INDEXES YIELD name WHERE name = 'person_name' RETURN name")
            .unwrap()
            .rows[0][0]
            .as_string(),
        Some("person_name")
    );
}

/// A statement whose own redo crosses the store's resolved per-commit WAL
/// payload cap (ADR-0650; here a lowered 1 MiB) is refused at that
/// statement, with the capacity refusal the commit would have produced
/// (ADR-0494) — not left to run on to a COMMIT that
/// fails with every later statement's work already done (LABS-858).
#[test]
fn explicit_txn_refuses_the_statement_that_crosses_the_commit_cap() {
    // A 1 MiB cap (ADR-0650's knob) keeps the crossing cheap: the payload
    // below is 2 MiB, over the cap, far under the expression cap.
    let db = Database::open_with(
        ":memory:",
        crate::OpenOptions {
            wal_payload_limit: Some(1 << 20),
            ..Default::default()
        },
    )
    .unwrap();
    let mut c = db.connect().unwrap();
    c.begin().unwrap();
    c.query("CREATE (:Small {p: 'x'})").unwrap();
    let err = c
        .query("CREATE (:Big {p: reduce(s = 'x', i IN range(1, 21) | s + s)})")
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::Capacity {
                kind: CapacityKind::WalPayload,
                ..
            }
        ),
        "{err}"
    );
    assert!(err.to_string().contains("1 MB"), "{err}");
    // Refused at that statement, so the transaction is failed there: the
    // next statement is turned away rather than run.
    let after = c.query("CREATE (:Later)").unwrap_err();
    assert!(after.to_string().contains("rollback required"), "{after}");
    assert!(c.in_transaction());
    c.rollback().unwrap();
}

/// The cap is the transaction's, not one statement's: statements that each
/// stay under it still cross it together, and the statement that takes the
/// accumulated redo over is the one refused.
#[test]
fn explicit_txn_refuses_the_statement_that_crosses_the_accumulated_cap() {
    // A 1 MiB cap (ADR-0650's knob): three 256 KiB statements fit under it
    // with their record overhead, the fourth takes the accumulated redo
    // over (each record carries its ops' framing bytes past the payload).
    let db = Database::open_with(
        ":memory:",
        crate::OpenOptions {
            wal_payload_limit: Some(1 << 20),
            ..Default::default()
        },
    )
    .unwrap();
    let mut c = db.connect().unwrap();
    c.begin().unwrap();
    let chunk = "CREATE (:Chunk {p: reduce(s = 'x', i IN range(1, 18) | s + s)})";
    for _ in 0..3 {
        c.query(chunk).unwrap();
    }
    let err = c.query(chunk).unwrap_err();
    assert!(
        matches!(
            err,
            Error::Capacity {
                kind: CapacityKind::WalPayload,
                ..
            }
        ),
        "{err}"
    );
    c.rollback().unwrap();
}

/// The refusal is the cap's, not a blanket size limit: a transaction whose
/// redo stays under it commits.
#[test]
fn explicit_txn_under_the_cap_commits() {
    let db = Database::open(":memory:").unwrap();
    let mut c = db.connect().unwrap();
    c.begin().unwrap();
    // 16 MiB (24 doublings of 'x'), and a second statement's redo on top of
    // it, all under the cap.
    c.query("CREATE (:Big {p: reduce(s = 'x', i IN range(1, 24) | s + s)})")
        .unwrap();
    c.query("CREATE (:Small {p: 'y'})").unwrap();
    c.commit().unwrap();
    let n = c.query("MATCH (n) RETURN count(n) AS n").unwrap();
    assert_eq!(n.rows[0][0], Value::Int(2));
}

/// The concurrency model: a connection is one session with one transaction
/// slot, and concurrent work uses another connection on the same database.
/// While the first connection holds an open write transaction, the second
/// reads only committed data, runs its own autocommit statements and its own
/// transaction, and neither sees the other's uncommitted writes.
#[test]
fn a_second_connection_sees_only_committed_data_and_runs_its_own_transaction() {
    let db = Database::open(":memory:").unwrap();
    let mut a = db.connect().unwrap();
    let mut b = db.connect().unwrap();
    let count = |c: &mut crate::Connection| {
        c.query("MATCH (n:P) RETURN count(n) AS c").unwrap().rows[0][0]
            .as_int()
            .expect("count is an Int")
    };
    a.query("CREATE (:P {n: 1})").unwrap();

    a.begin().unwrap();
    a.query("CREATE (:P {n: 2})").unwrap();
    assert_eq!(count(&mut a), 2, "the open transaction reads its own write");
    assert_eq!(
        count(&mut b),
        1,
        "the other connection reads committed data"
    );

    // The other connection's autocommit write runs and is durable at once.
    b.query("CREATE (:P {n: 3})").unwrap();
    assert!(!b.in_transaction());
    assert_eq!(
        count(&mut a),
        2,
        "the open transaction keeps its begin-time view"
    );

    // It can open and finish its own transaction while the first stays open.
    b.begin().unwrap();
    b.query("CREATE (:P {n: 4})").unwrap();
    assert_eq!(
        count(&mut a),
        2,
        "an uncommitted write is private to its connection"
    );
    b.commit().unwrap();
    assert_eq!(count(&mut a), 2);

    a.commit().unwrap();
    assert_eq!(count(&mut b), 4);
}

/// Inside an open transaction a plain statement is not an independent
/// autocommit: it joins the transaction, so a rollback discards it.
#[test]
fn a_plain_statement_on_a_connection_with_an_open_transaction_joins_it() {
    let db = Database::open(":memory:").unwrap();
    let mut a = db.connect().unwrap();
    let mut b = db.connect().unwrap();
    a.begin().unwrap();
    let r = a.query("CREATE (:P)").unwrap();
    assert!(
        r.bookmark.is_none(),
        "inside a transaction nothing is committed yet"
    );
    assert!(a.in_transaction());
    a.rollback().unwrap();
    let seen = b.query("MATCH (n:P) RETURN count(n) AS c").unwrap();
    assert_eq!(seen.rows[0][0], Value::Int(0));
}

/// A failed transaction poisons the connection: a plain statement that would
/// otherwise autocommit is refused until `rollback`, while another connection
/// is unaffected.
#[test]
fn a_failed_transaction_refuses_the_connections_plain_statements_until_rollback() {
    let db = Database::open(":memory:").unwrap();
    let mut a = db.connect().unwrap();
    let mut b = db.connect().unwrap();
    a.begin().unwrap();
    assert!(a.query("RETURN nosuchvar").is_err());
    assert_eq!(
        a.query("RETURN 1 AS one").unwrap_err().to_string(),
        "semantic error: transaction failed; rollback required"
    );
    let one = |c: &mut crate::Connection| c.query("RETURN 1 AS one").unwrap().rows[0][0].clone();
    assert_eq!(one(&mut b), Value::Int(1));
    a.rollback().unwrap();
    assert_eq!(one(&mut a), Value::Int(1));
}
