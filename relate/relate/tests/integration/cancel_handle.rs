//! ADR-0906: a connection's cancel handle ends the statement running on it
//! from another thread, is dropped between statements, and never outlives
//! its meaning with the connection.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use relate::{Connection, Database, Error, Value};

/// A statement that runs far longer than the cancel latency.
const LONG: &str = "UNWIND range(1, 100000) AS a UNWIND range(1, 100000) AS b RETURN a + b";

/// Run `cypher` on `conn` while another thread cancels the handle until the
/// statement has ended. The canceller repeats, because a cancel that lands
/// before the statement starts is dropped (ADR-0906); only one statement
/// runs, so a repeat can never reach another.
fn cancelled_from_another_thread(
    conn: &mut Connection,
    cypher: &str,
) -> Result<relate::QueryResult, Error> {
    let handle = conn.cancel_handle();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(20));
                handle.cancel();
            }
        });
        let outcome = conn.query(cypher);
        done.store(true, Ordering::Release);
        outcome
    })
}

#[test]
fn a_cancel_from_another_thread_ends_the_running_statement() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    let error = cancelled_from_another_thread(&mut conn, LONG).unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
    assert_eq!(error.to_string(), "query cancelled");
    // The connection stays usable.
    assert_eq!(
        conn.query("RETURN 1 AS one").unwrap().rows,
        vec![vec![Value::Int(1)]]
    );
}

#[test]
fn a_cancel_between_statements_is_dropped_not_remembered() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    let handle = conn.cancel_handle();
    handle.cancel();
    handle.cancel();
    assert_eq!(
        conn.query("RETURN 1 AS one").unwrap().rows,
        vec![vec![Value::Int(1)]]
    );
    // Settled statements leave the slot empty again.
    handle.cancel();
    assert_eq!(
        conn.query("RETURN 2 AS two").unwrap().rows,
        vec![vec![Value::Int(2)]]
    );
}

/// A cancel is a statement failure like a timeout: in an explicit
/// transaction it fails the transaction, which then needs its rollback, and
/// nothing of it becomes durable. The connection stays usable after.
#[test]
fn a_cancel_inside_an_explicit_transaction_fails_it_like_a_timeout() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.begin().unwrap();
    conn.query("CREATE (:Doomed)").unwrap();
    let error = cancelled_from_another_thread(&mut conn, LONG).unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
    let refused = conn.query("RETURN 1 AS one").unwrap_err();
    assert!(
        refused.to_string().contains("rollback required"),
        "{refused}"
    );
    conn.rollback().unwrap();
    assert_eq!(
        conn.query("MATCH (n:Doomed) RETURN count(n) AS c")
            .unwrap()
            .rows,
        vec![vec![Value::Int(0)]]
    );
}

/// A write batch restores the cancelled statement to its mark and stays
/// alive: the earlier statements commit, the cancelled one's writes do not.
#[test]
fn a_cancelled_statement_in_a_write_batch_is_undone_and_the_batch_survives() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    conn.begin_write_batch();
    conn.query("CREATE (:Kept)").unwrap();
    let error = cancelled_from_another_thread(
        &mut conn,
        "UNWIND range(1, 100000) AS a UNWIND range(1, 100000) AS b CREATE (:Doomed {a: a})",
    )
    .unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
    conn.commit_write_batch().unwrap();
    assert_eq!(
        conn.query("MATCH (n:Doomed) RETURN count(n) AS c")
            .unwrap()
            .rows,
        vec![vec![Value::Int(0)]]
    );
    assert_eq!(
        conn.query("MATCH (n:Kept) RETURN count(n) AS c")
            .unwrap()
            .rows,
        vec![vec![Value::Int(1)]]
    );
}

#[test]
fn a_handle_outlives_its_connection_as_a_no_op() {
    let db = Database::open(":memory:").unwrap();
    let conn = db.connect().unwrap();
    let handle = conn.cancel_handle();
    let clone = handle.clone();
    drop(conn);
    handle.cancel();
    clone.cancel();
    // The database and a fresh connection are untouched.
    let mut next = db.connect().unwrap();
    assert_eq!(
        next.query("RETURN 1 AS one").unwrap().rows,
        vec![vec![Value::Int(1)]]
    );
}
