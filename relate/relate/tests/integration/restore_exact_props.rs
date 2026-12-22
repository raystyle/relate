//! A checkpoint restore sizes each node's property vectors to their stored
//! count; the round trip returns every property set unchanged, and a later
//! write to a restored node keeps them.

use relate::test_opts::{count, writable};
use relate::{Database, Value};

use relate_test_support::uri;

use crate::common;

const COUNTS: [usize; 9] = [0, 1, 2, 3, 5, 8, 9, 16, 17];

fn create_statement(n: usize) -> String {
    let mut props = vec![format!("n: {n}")];
    props.extend((0..n).map(|i| format!("k{i:02}: {}", i * 7)));
    format!("CREATE (:Probe {{{}}})", props.join(", "))
}

/// Every probe's property map, in `n` order, as one comparable string.
fn property_sets(db: &Database) -> String {
    let mut conn = db.connect().unwrap();
    let rows = common::rows::rows(
        &mut conn,
        "MATCH (p:Probe) RETURN p.n AS n, properties(p) AS props ORDER BY n",
    );
    assert_eq!(rows.len(), COUNTS.len());
    format!("{rows:?}")
}

#[test]
fn a_restore_round_trip_returns_identical_property_sets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store");
    let db = Database::open_with(uri(&path), writable()).unwrap();
    let mut conn = db.connect().unwrap();
    for n in COUNTS {
        conn.execute(&create_statement(n)).unwrap();
    }
    let before = property_sets(&db);
    db.checkpoint().unwrap();
    drop(conn);
    drop(db);

    let db = Database::open_with(uri(&path), writable()).unwrap();
    assert_eq!(count(&db, "Probe"), COUNTS.len() as i64);
    assert_eq!(property_sets(&db), before);

    // A first add on a restored node keeps the rest.
    let mut conn = db.connect().unwrap();
    conn.execute("MATCH (p:Probe {n: 9}) SET p.extra = 1")
        .unwrap();
    let scalar = |conn: &mut relate::Connection, q: &str| common::rows::scalar_one(conn, q);
    assert_eq!(
        scalar(&mut conn, "MATCH (p:Probe {n: 9}) RETURN size(keys(p))"),
        Value::Int(11)
    );
    assert_eq!(
        scalar(&mut conn, "MATCH (p:Probe {n: 9}) RETURN p.k08"),
        Value::Int(56)
    );
}
