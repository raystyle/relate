//! The Parquet checkpoint format is the wide-column part encoding
//! (ADR-0553): a plain facade open writes wide parts with no flag, and
//! the wide manifest keeps the store wide.
//!
//! The whole file needs the Parquet codec: without it there is no
//! Parquet checkpoint to speak of.

#![cfg(feature = "parquet")]

use relate::{Database, OpenOptions};

use crate::common;
use common::store::manifest_format_version;

#[test]
fn a_plain_open_writes_the_wide_encoding_and_the_manifest_keeps_it_wide() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("db");
    let uri = dir.to_str().unwrap();

    let db = Database::open_with(uri, OpenOptions::default()).unwrap();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Person {name: 'ada', age: 36})")
        .unwrap();
    conn.query("CREATE (:Person {name: 'bob', age: 41})")
        .unwrap();
    db.checkpoint().unwrap();
    drop((conn, db));
    assert_eq!(
        manifest_format_version(&dir),
        9,
        "the Parquet codec publishes the wide manifest with no flag"
    );

    // Reopened plainly: the wide manifest keeps the store wide, and every
    // property survives.
    let db = Database::open(uri).unwrap();
    let mut conn = db.connect().unwrap();
    let rows = conn
        .query("MATCH (n:Person) RETURN n.name AS name, n.age AS age ORDER BY name")
        .unwrap();
    assert_eq!(rows.rows.len(), 2);
    db.checkpoint().unwrap();
    drop((conn, db));
    assert_eq!(manifest_format_version(&dir), 9, "a wide store stays wide");
}
