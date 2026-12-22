//! Calling the synchronous engine from an async host: run each statement on
//! a blocking thread and hand the connection and answer back through its `JoinHandle`, so
//! the host's executor thread never waits on a query or an fsync.
//!
//! Run with `cargo run -p relate --example async_host`.
//!
//! The crate has no async API and links no async runtime. Under Tokio the
//! same closure goes to `tokio::task::spawn_blocking(move || ...)` and the
//! `JoinHandle` is awaited in place of `join`; the connection is
//! moved into the closure and moved back out with the answer, so one
//! statement runs on it at a time.

use std::thread::{self, JoinHandle};

use relate::{Connection, Database, Result, Value};

/// One statement on a blocking thread: the connection moves in and comes
/// back with the answer. The caller `join`s (an async host awaits the
/// runtime's `JoinHandle` instead of running the query itself); dropping the
/// handle detaches the thread and discards the answer with the connection.
fn run_blocking(
    mut conn: Connection,
    cypher: &'static str,
) -> JoinHandle<(Connection, Result<Vec<Vec<Value>>>)> {
    thread::spawn(move || {
        let answer = conn.query(cypher).map(|result| result.rows);
        (conn, answer)
    })
}

fn main() -> Result<()> {
    let db = Database::open(":memory:")?;
    let conn = db.connect()?;

    let (conn, written) = run_blocking(conn, "CREATE (:Person {name: 'Alice'})")
        .join()
        .expect("the blocking thread answers");
    written?;

    let (_conn, rows) = run_blocking(conn, "MATCH (p:Person) RETURN count(p) AS c")
        .join()
        .expect("the blocking thread answers");
    let rows = rows?;
    assert_eq!(rows.len(), 1);
    println!("persons: {:?}", rows[0]);
    Ok(())
}
