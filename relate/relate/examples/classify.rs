//! Statement classification without execution (the access gate's
//! classifier): `Connection::classify` plans the statement **as sent**
//! with its parameters bound and returns the `EXPLAIN` run's result shape
//! — the plan-derived query type, the structured plan tree and the
//! plan-time notifications — without wrapping an `EXPLAIN` keyword around
//! the caller's text and without executing anything, a caller-typed
//! `PROFILE` included.
//!
//! Run with `cargo run -p relate --example classify`.

use std::collections::BTreeMap;

use relate::{Database, QueryType, Result, Value};

fn main() -> Result<()> {
    let db = Database::open(":memory:")?;
    let mut conn = db.connect()?;

    // The query type, classified from the plan before anything runs.
    let classified = conn.classify("MATCH (n:Person) RETURN n", BTreeMap::new())?;
    assert_eq!(classified.header.query_type, QueryType::Read);
    assert!(classified.plan.is_some());
    assert!(classified.rows.is_empty());

    // Parameters bind, so the plan is exactly the run's.
    let classified = conn.classify(
        "MATCH (n:Person {name: $name}) RETURN n",
        BTreeMap::from([("name".to_string(), Value::String("Ada".into()))]),
    )?;
    assert_eq!(classified.header.query_type, QueryType::Read);

    // A write classifies `w` and leaves the graph untouched — under a
    // caller-typed PROFILE too: classification only ever plans.
    for src in ["CREATE (n:Person)", "PROFILE CREATE (n:Person)"] {
        let classified = conn.classify(src, BTreeMap::new())?;
        assert_eq!(classified.header.query_type, QueryType::Write, "{src}");
    }
    let count = conn.query("MATCH (n:Person) RETURN count(n) AS c")?;
    assert_eq!(count.rows[0][0], Value::Int(0));

    // A caller-typed EXPLAIN plans its inner statement.
    let classified = conn.classify("EXPLAIN MATCH (n) RETURN n", BTreeMap::new())?;
    assert_eq!(classified.header.query_type, QueryType::Read);

    // A syntax error echoes the statement as sent — the same text a plain
    // run reports, with the caret at the caller's own column.
    let classified = conn
        .classify("MATCH (n RETURN n", BTreeMap::new())
        .unwrap_err()
        .to_string();
    let ran = conn.query("MATCH (n RETURN n").unwrap_err().to_string();
    assert_eq!(classified, ran);
    assert!(!classified.contains("EXPLAIN"));

    println!("classify ok: query type, plan and syntax echo of the statement as sent");
    Ok(())
}
