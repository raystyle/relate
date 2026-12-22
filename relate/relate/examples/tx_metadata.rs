//! Transaction metadata: `CALL tx.setMetaData(map)` attaches a map to the
//! current transaction and `CALL tx.getMetaData()` reads it back. An
//! autocommit statement is its own transaction; an explicit transaction
//! keeps the map across its statements, a second set replaces it, and the
//! commit (or a rollback) ends it.
//!
//! Run with `cargo run -p relate --example tx_metadata`.

use std::collections::BTreeMap;

use relate::{Database, Result, Value};

const GET: &str = "CALL tx.getMetaData() YIELD metadata RETURN metadata";

fn meta(job: &str) -> Value {
    Value::map(BTreeMap::from([(
        "job".to_string(),
        Value::String(job.into()),
    )]))
}

fn current(conn: &mut relate::Connection) -> Result<Value> {
    Ok(conn.query(GET)?.rows.remove(0).remove(0))
}

fn main() -> Result<()> {
    let db = Database::open(":memory:")?;
    let mut conn = db.connect()?;

    // Nothing set: the empty map.
    assert_eq!(current(&mut conn)?, Value::map(BTreeMap::new()));

    conn.begin()?;
    conn.query("CALL tx.setMetaData({job: 'nightly-import'})")?;
    assert_eq!(current(&mut conn)?, meta("nightly-import"));
    // A second set replaces the map; it never merges.
    conn.query("CALL tx.setMetaData({job: 'cleanup'})")?;
    assert_eq!(current(&mut conn)?, meta("cleanup"));
    conn.commit()?;

    // The commit ended it: the next transaction starts empty.
    assert_eq!(current(&mut conn)?, Value::map(BTreeMap::new()));

    // An autocommit statement is its own transaction: the set is visible
    // inside the statement and gone after it.
    let same = conn.query(
        "CALL tx.setMetaData({job: 'inline'}) CALL tx.getMetaData() YIELD metadata RETURN metadata",
    )?;
    assert_eq!(same.rows[0][0], meta("inline"));
    assert_eq!(current(&mut conn)?, Value::map(BTreeMap::new()));
    println!("tx_metadata example ok");
    Ok(())
}
