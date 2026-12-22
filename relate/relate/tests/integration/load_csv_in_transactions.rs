//! `LOAD CSV` feeding `CALL { … } IN TRANSACTIONS` (REL8-1744): the clause
//! pair users write for a bulk import. Both subquery spellings run, the
//! batches commit, and a failing batch is reported per `ON ERROR`.

use relate::{Database, Value};

use crate::common;
use common::load_csv::store_with;
use common::rows;
use common::values::string;

fn count(db: &Database, label: &str) -> i64 {
    rows::count(
        &mut db.connect().unwrap(),
        &format!("MATCH (n:{label}) RETURN count(n) AS c"),
    )
}

/// The scoped (`CALL (row)`) and the legacy (`WITH row`) importing forms
/// both accept the outer `LOAD CSV` rows, in several batches, and the
/// writes land.
#[test]
fn a_load_csv_feeds_both_call_in_transactions_spellings() {
    let (_dir, db) = store_with("rows.csv", b"id,name\n1,a\n2,b\n3,c\n4,d\n5,e\n");
    let mut conn = db.connect().unwrap();
    for (subquery, label) in [
        (
            "CALL (row) { CREATE (:Scoped {id: toInteger(row.id)}) }",
            "Scoped",
        ),
        (
            "CALL { WITH row CREATE (:Legacy {id: toInteger(row.id)}) }",
            "Legacy",
        ),
    ] {
        conn.query(&format!(
            "LOAD CSV WITH HEADERS FROM 'rows.csv' AS row {subquery} \
             IN TRANSACTIONS OF 2 ROWS"
        ))
        .unwrap();
        assert_eq!(count(&db, label), 5, "{subquery}");
    }
}

/// A clause between the `LOAD CSV` and the call (`WITH … SKIP`) and a
/// trailing `RETURN` over the call's rows both work.
#[test]
fn rows_flow_through_a_with_and_out_to_a_return() {
    let (_dir, db) = store_with("rows.csv", b"1\n2\n3\n4\n");
    let rows = db
        .connect()
        .unwrap()
        .query(
            "LOAD CSV FROM 'rows.csv' AS row WITH row SKIP 1 \
             CALL (row) { CREATE (:Kept {v: row[0]}) } IN TRANSACTIONS OF 2 ROWS \
             RETURN count(*) AS n",
        )
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Int(3)]]);
    assert_eq!(count(&db, "Kept"), 3);
}

/// One batch per row with `ON ERROR CONTINUE`: the row whose body fails is
/// reported uncommitted, the others commit.
#[test]
fn a_failing_batch_is_reported_and_the_rest_commit() {
    let (_dir, db) = store_with("rows.csv", b"id\n1\n2\n3\n");
    let rows = db
        .connect()
        .unwrap()
        .query(
            "LOAD CSV WITH HEADERS FROM 'rows.csv' AS row \
             CALL (row) { CREATE (:Item {k: 1 / CASE row.id WHEN '2' THEN 0 ELSE 1 END}) } \
             IN TRANSACTIONS OF 1 ROW ON ERROR CONTINUE REPORT STATUS AS s \
             RETURN row.id AS id, s.committed AS committed ORDER BY id",
        )
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        vec![
            vec![string("1"), Value::Bool(true)],
            vec![string("2"), Value::Bool(false)],
            vec![string("3"), Value::Bool(true)],
        ]
    );
    assert_eq!(count(&db, "Item"), 2);
}
