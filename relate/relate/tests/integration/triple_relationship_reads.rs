//! Regression tests for `{id, amount, ts}` relationships (ADR-1007):
//! relationships store properties in `CompactProps` with interned keys so
//! reads, `WHERE` filters, aggregations, relationship indexes, mutations,
//! WAL replay, and checkpoint restore all observe exact values even when no
//! other entity has interned `"id"`, `"amount"`, or `"ts"`.

use std::collections::BTreeMap;

use relate::{Database, Value};

fn store() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db").to_str().unwrap().to_string();
    (dir, path)
}

fn assert_tx1_reads(conn: &mut relate::Connection) {
    let res = conn
        .query("MATCH ()-[t:PAID]->() RETURN t.id, t.amount, t.ts, properties(t)")
        .unwrap();
    let expected_map = Value::Map(std::sync::Arc::new(
        BTreeMap::from([
            ("amount".to_string(), Value::Int(5)),
            ("id".to_string(), Value::String("tx-1".into())),
            ("ts".to_string(), Value::Int(1)),
        ])
        .into(),
    ));
    assert_eq!(
        res.rows,
        vec![vec![
            Value::String("tx-1".into()),
            Value::Int(5),
            Value::Int(1),
            expected_map,
        ]]
    );

    let filtered = conn
        .query("MATCH ()-[t:PAID]->() WHERE t.amount = 5 AND t.id = 'tx-1' AND t.ts = 1 RETURN count(t)")
        .unwrap();
    assert_eq!(filtered.rows, vec![vec![Value::Int(1)]]);

    let agg = conn
        .query("MATCH ()-[t:PAID]->() RETURN sum(t.amount) AS volume, count(t) AS n")
        .unwrap();
    assert_eq!(agg.rows, vec![vec![Value::Int(5), Value::Int(1)]]);
}

#[test]
fn triple_shaped_relationship_reads_filters_aggregates_and_indexes_in_memory() {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();

    // No other entity carries `id`, `amount`, or `ts`.
    conn.query("CREATE (:A)-[:PAID {id: 'tx-1', amount: 5, ts: 1}]->(:A)")
        .unwrap();

    assert_tx1_reads(&mut conn);

    // Relationship range index on (:PAID).amount
    conn.query("CREATE RANGE INDEX paid_amount IF NOT EXISTS FOR ()-[r:PAID]-() ON (r.amount)")
        .unwrap();
    let indexed = conn
        .query("MATCH ()-[r:PAID]->() WHERE r.amount = 5 RETURN r.id")
        .unwrap();
    assert_eq!(indexed.rows, vec![vec![Value::String("tx-1".into())]]);

    // Float amount + SET + REMOVE
    conn.query("CREATE (:A)-[:PAID {id: 'tx-2', amount: 12.5, ts: 2}]->(:A)")
        .unwrap();
    let float_read = conn
        .query("MATCH ()-[t:PAID {id: 'tx-2'}]->() RETURN t.id, t.amount, t.ts")
        .unwrap();
    assert_eq!(
        float_read.rows,
        vec![vec![
            Value::String("tx-2".into()),
            Value::Float(12.5),
            Value::Int(2),
        ]]
    );

    conn.query("MATCH ()-[t:PAID {id: 'tx-2'}]->() SET t.amount = t.amount + 1")
        .unwrap();
    let after_set = conn
        .query("MATCH ()-[t:PAID {id: 'tx-2'}]->() RETURN t.amount")
        .unwrap();
    assert_eq!(after_set.rows, vec![vec![Value::Float(13.5)]]);

    conn.query("MATCH ()-[t:PAID {id: 'tx-2'}]->() REMOVE t.amount")
        .unwrap();
    let after_remove = conn
        .query("MATCH ()-[t:PAID {id: 'tx-2'}]->() RETURN t.id, t.amount, t.ts")
        .unwrap();
    assert_eq!(
        after_remove.rows,
        vec![vec![
            Value::String("tx-2".into()),
            Value::Null,
            Value::Int(2),
        ]]
    );
}

#[test]
fn triple_shaped_relationship_survives_wal_and_checkpoint_reopen() {
    let (_dir, path) = store();

    // 1. Write only to WAL (no checkpoint) and close.
    {
        let db = Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query("CREATE (:A)-[:PAID {id: 'tx-1', amount: 5, ts: 1}]->(:A)")
            .unwrap();
        assert_tx1_reads(&mut conn);
    }

    // 2. WAL-only reopen: verify reads and filters, then checkpoint and close.
    {
        let db = Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        assert_tx1_reads(&mut conn);
        let cp = conn.query("CALL db.checkpoint()").unwrap();
        assert_eq!(cp.rows[0][0], Value::Bool(true));
    }

    // 3. Checkpoint reopen: verify reads and filters still return exact values.
    {
        let db = Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        assert_tx1_reads(&mut conn);
    }
}
