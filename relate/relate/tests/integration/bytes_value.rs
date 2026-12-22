//! ADR-0327, ADR-0915: the byte array through the public Rust API. A
//! `Value::Bytes` parameter flows through expressions, collections,
//! DISTINCT and ORDER BY into the result, types as `LIST<INTEGER>`, stamps
//! the `BINARY` column type, stores as a node or relationship property, and
//! fails with the typed `TypeError` only inside a list, writing nothing.
//!
//! The expectations here were checked against a live Neo4j 2026.11 through
//! its Query API (a `Base64` parameter): it stores the array, reads it back
//! as `Base64`, types it `LIST<INTEGER NOT NULL> NOT NULL` with `size` 3,
//! compares equal and byte-wise ordered, and refuses a list holding one with
//! `TypeError` and the text pinned in `LIST_REFUSAL`.

use crate::common;

use relate::{Error, Value};

use common::fixtures::connection;
use common::values::params;

fn bytes(b: &[u8]) -> Value {
    Value::Bytes(b.into())
}

#[test]
fn a_bytes_parameter_round_trips_through_expressions_and_collections() {
    let mut conn = connection();
    let r = conn
        .query_with_params(
            "RETURN $b AS b, [$b, $b] AS l, {k: $b} AS m, $b = $c AS same, \
             valueType($b) AS t, $b IS :: LIST<INTEGER NOT NULL> AS typed",
            params(&[("b", bytes(&[0, 1, 255])), ("c", bytes(&[0, 1, 255]))]),
        )
        .unwrap();
    let row = &r.rows[0];
    assert_eq!(row[0], bytes(&[0, 1, 255]));
    assert_eq!(
        row[1],
        Value::List(vec![bytes(&[0, 1, 255]), bytes(&[0, 1, 255])].into())
    );
    let Value::Map(m) = &row[2] else {
        panic!("expected a map, got {:?}", row[2]);
    };
    assert_eq!(m["k"], bytes(&[0, 1, 255]));
    assert_eq!(row[3], Value::Bool(true));
    assert_eq!(
        row[4],
        Value::String("LIST<INTEGER NOT NULL> NOT NULL".into())
    );
    assert_eq!(row[5], Value::Bool(true));
    assert_eq!(r.header.column_types[0], "BINARY");
}

#[test]
fn distinct_and_order_by_key_byte_wise() {
    let mut conn = connection();
    let r = conn
        .query_with_params(
            "UNWIND $xs AS x RETURN DISTINCT x ORDER BY x",
            params(&[(
                "xs",
                Value::List(vec![bytes(&[2]), bytes(&[1, 9]), bytes(&[2]), bytes(&[1])].into()),
            )]),
        )
        .unwrap();
    let column: Vec<Value> = r.rows.into_iter().map(|mut row| row.remove(0)).collect();
    assert_eq!(column, vec![bytes(&[1]), bytes(&[1, 9]), bytes(&[2])]);
}

const LIST_REFUSAL: &str = "Collections containing collections can not be stored in properties.";

/// ADR-0915: a byte array is a storable property value on nodes and
/// relationships through every write form that shares the one check; a list
/// holding one, at any depth, stays the typed `TypeError` and writes
/// nothing.
#[test]
fn a_list_holding_a_byte_array_is_a_typed_type_error_and_writes_nothing() {
    let mut conn = connection();
    conn.query("CREATE (:Seed {k: 1})-[:R]->(:Seed {k: 2})")
        .unwrap();
    for statement in [
        "CREATE (:T {bs: [$b]})",
        "CREATE (:T {bs: [[$b]]})",
        "MERGE (:T {bs: [$b]})",
        "MATCH (n:Seed {k: 1}) SET n.bs = [$b]",
        "MATCH (n:Seed {k: 1}) SET n = {bs: [$b]}",
        "MATCH (n:Seed {k: 1}) SET n += {bs: [$b]}",
        "MATCH ()-[r:R]->() SET r.bs = [$b]",
        "MATCH (a:Seed {k: 1}), (b:Seed {k: 2}) CREATE (a)-[:R2 {bs: [$b]}]->(b)",
    ] {
        let err = conn
            .query_with_params(statement, params(&[("b", bytes(&[7]))]))
            .expect_err(statement);
        let Error::TypeError(detail) = &err else {
            panic!("{statement}: expected Error::TypeError, got {err:?}");
        };
        assert_eq!(detail, LIST_REFUSAL, "{statement}");
    }
    let r = conn
        .query(
            "MATCH (n) WHERE n:T OR n.bs IS NOT NULL RETURN count(n) AS nodes \
             UNION ALL MATCH ()-[r]->() WHERE r.bs IS NOT NULL OR type(r) = 'R2' \
             RETURN count(r) AS nodes",
        )
        .unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(0)], vec![Value::Int(0)]]);
}

/// Every write form stores a byte array, the empty array included, and
/// reads it back as the same bytes, compares byte-wise, reports its size and
/// type, and a range index over the key is accepted (answered by scan).
#[test]
fn a_byte_array_stores_on_nodes_and_relationships_and_reads_back() {
    let mut conn = connection();
    let p = params(&[("b", bytes(&[0, 1, 255])), ("e", bytes(&[]))]);
    conn.query_with_params(
        "CREATE (:T {id: 1, b: $b})-[:R {b: $b}]->(:T {id: 2, b: $e})",
        p.clone(),
    )
    .unwrap();
    conn.query_with_params("MERGE (:T {id: 3, b: $b})", p.clone())
        .unwrap();
    conn.query_with_params(
        "MATCH (n:T {id: 2}) SET n.b2 = $b, n += {b3: $e}",
        p.clone(),
    )
    .unwrap();
    conn.query_with_params("MATCH (n:T {id: 3}) SET n = {id: 3, b: $b}", p.clone())
        .unwrap();
    conn.query_with_params("MATCH ()-[r:R]->() SET r.b2 = $e", p.clone())
        .unwrap();

    let r = conn
        .query("MATCH (n:T) RETURN n.id AS id, n.b AS b ORDER BY id")
        .unwrap();
    assert_eq!(r.rows[0], vec![Value::Int(1), bytes(&[0, 1, 255])]);
    assert_eq!(r.rows[1], vec![Value::Int(2), bytes(&[])]);
    assert_eq!(r.rows[2], vec![Value::Int(3), bytes(&[0, 1, 255])]);
    assert_eq!(r.header.column_types[1], "BINARY");

    let r = conn
        .query_with_params(
            "MATCH (n:T) WHERE n.b = $b RETURN count(n) AS c, \
             valueType(head(collect(n.b))) AS t, size(head(collect(n.b))) AS len",
            p.clone(),
        )
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Int(2));
    assert_eq!(
        r.rows[0][1],
        Value::String("LIST<INTEGER NOT NULL> NOT NULL".into())
    );
    assert_eq!(r.rows[0][2], Value::Int(3));
    let r = conn
        .query("MATCH (n:T {id: 2}) RETURN n.b2 AS b2, n.b3 AS b3")
        .unwrap();
    assert_eq!(r.rows[0], vec![bytes(&[0, 1, 255]), bytes(&[])]);
    let r = conn
        .query("MATCH ()-[r:R]->() RETURN r.b AS b, r.b2 AS b2")
        .unwrap();
    assert_eq!(r.rows[0], vec![bytes(&[0, 1, 255]), bytes(&[])]);

    conn.query("CREATE RANGE INDEX t_b FOR (n:T) ON (n.b)")
        .unwrap();
    let r = conn
        .query_with_params("MATCH (n:T) WHERE n.b = $b RETURN count(n) AS c", p)
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Int(2));
}

/// A stored byte array is durable on a directory store: it replays from
/// the WAL on a reopen with no checkpoint, survives an explicit checkpoint
/// and its reopen, and a later write still sees it (ADR-0915).
#[test]
fn a_stored_byte_array_survives_wal_replay_and_a_checkpoint_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db").to_str().unwrap().to_string();
    let all: Vec<u8> = (0..=255).collect();
    let read = |path: &str| {
        let db = relate::Database::open(path).unwrap();
        let mut conn = db.connect().unwrap();
        let r = conn
            .query("MATCH (n:T) RETURN n.b AS b, size(n.b) AS len ORDER BY len")
            .unwrap();
        let rel = conn.query("MATCH ()-[r:R]->() RETURN r.b AS b").unwrap();
        (r.rows, rel.rows)
    };
    {
        let db = relate::Database::open(&path).unwrap();
        let mut conn = db.connect().unwrap();
        conn.query_with_params(
            "CREATE (:T {b: $all}), (:T {b: $none})-[:R {b: $all}]->(:T {b: $x})",
            params(&[
                ("all", bytes(&all)),
                ("none", bytes(&[])),
                ("x", bytes(&[7])),
            ]),
        )
        .unwrap();
    }
    let expected_nodes = vec![
        vec![bytes(&[]), Value::Int(0)],
        vec![bytes(&[7]), Value::Int(1)],
        vec![bytes(&all), Value::Int(256)],
    ];
    let expected_rels = vec![vec![bytes(&all)]];
    // WAL replay: nothing has been checkpointed yet.
    assert_eq!(read(&path), (expected_nodes.clone(), expected_rels.clone()));
    {
        let db = relate::Database::open(&path).unwrap();
        db.checkpoint().unwrap();
    }
    // Snapshot load.
    assert_eq!(read(&path), (expected_nodes.clone(), expected_rels.clone()));
    {
        let db = relate::Database::open(&path).unwrap();
        db.connect()
            .unwrap()
            .query_with_params(
                "MATCH (n:T) WHERE size(n.b) = 1 SET n.b = $y",
                params(&[("y", bytes(&[9, 9]))]),
            )
            .unwrap();
    }
    let (nodes, _) = read(&path);
    assert_eq!(nodes[1], vec![bytes(&[9, 9]), Value::Int(2)]);
}

/// ADR-0915, ADR-0764: a byte array that reaches a range index respects the
/// index's key-size cap, at Neo4j's boundary (checked against a live
/// Neo4j 2026.11: 8163 bytes fit an entry, 8164 give a key of 8176 bytes
/// and refuse). The refused statement writes nothing, and a huge array
/// cannot reach the index.
#[test]
fn a_byte_array_respects_the_range_index_key_cap() {
    let mut conn = connection();
    conn.query("CREATE RANGE INDEX b_idx FOR (n:B) ON (n.b)")
        .unwrap();
    let fits = vec![1u8; 8163];
    conn.query_with_params(
        "CREATE (:B {b: $b})",
        params(&[("b", Value::Bytes(fits.as_slice().into()))]),
    )
    .unwrap();
    for len in [8164usize, 100_000] {
        let err = conn
            .query_with_params(
                "CREATE (:B {b: $b})",
                params(&[("b", Value::Bytes(vec![1u8; len].into()))]),
            )
            .expect_err("an over-cap byte array on a range index must refuse");
        let text = err.to_string();
        assert!(
            text.contains("b_idx") && text.contains("too large for the index"),
            "{text}"
        );
        if len == 8164 {
            assert!(text.contains("8176"), "{text}");
        }
    }
    let r = conn.query("MATCH (n:B) RETURN count(n) AS c").unwrap();
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
}
