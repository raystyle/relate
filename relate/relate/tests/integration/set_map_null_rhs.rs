//! REL8-3153: a null right-hand side of `SET n = <expr>` is rejected at
//! runtime like `SET n += null` — live Neo4j raises a `TypeError` per row
//! reaching the item — instead of clearing the target's properties. A null
//! target still drops the item before its right-hand side runs, and a
//! zero-row match never evaluates it.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_error_class, assert_rejected, run, scalar_one};
use relate::Value;

const REPLACE_NOT_A_MAP: &str = "SET all properties requires a map";

fn person() -> relate::Connection {
    let mut conn = connection();
    run(&mut conn, "CREATE (:Person {name: 'x', age: 1})");
    conn
}

#[test]
fn a_null_source_on_a_present_target_is_a_type_error_and_writes_nothing() {
    let mut conn = person();
    for query in [
        "MATCH (n:Person) SET n = null",
        "MATCH (n:Person) SET n = null RETURN count(*) AS c",
        "OPTIONAL MATCH (m:Nobody) MATCH (n:Person) SET n = properties(m)",
        "MERGE (n:Person {name: 'x'}) ON MATCH SET n = null",
    ] {
        let error = assert_rejected(&mut conn, query, REPLACE_NOT_A_MAP);
        assert_error_class(&error, "TypeError", query);
    }
    let text = common::rows::err_text(conn.query_with_params(
        "MATCH (n:Person) SET n = $p",
        common::values::params(&[("p", Value::Null)]),
    ));
    assert!(text.contains(REPLACE_NOT_A_MAP), "{text}");
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Person) RETURN n.age"),
        Value::Int(1)
    );
}

#[test]
fn a_relationship_target_rejects_a_null_source_too() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:A)-[:R {k: 1}]->(:B)");
    assert_rejected(
        &mut conn,
        "MATCH ()-[r:R]->() SET r = null",
        REPLACE_NOT_A_MAP,
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH ()-[r:R]->() RETURN r.k"),
        Value::Int(1)
    );
}

#[test]
fn a_zero_row_match_and_a_null_target_never_evaluate_the_source() {
    let mut conn = person();
    for query in [
        "MATCH (n:NoSuch) SET n = null RETURN count(*) AS c",
        "MATCH (n:NoSuch) SET n = null",
        "OPTIONAL MATCH (n:Nobody) SET n = null RETURN n",
        "OPTIONAL MATCH (m:Nobody) OPTIONAL MATCH (n:Nobody) SET n = properties(m) RETURN n",
    ] {
        run(&mut conn, query);
    }
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Person) RETURN n.age"),
        Value::Int(1)
    );
}

#[test]
fn a_map_source_still_replaces_and_a_merge_null_still_fails() {
    let mut conn = person();
    run(&mut conn, "MATCH (n:Person) SET n = {k: 2}");
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Person) RETURN n.k"),
        Value::Int(2)
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Person) RETURN n.age"),
        Value::Null
    );
    run(&mut conn, "MATCH (n:Person) SET n = {}");
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Person) RETURN n.k"),
        Value::Null
    );
    assert_rejected(
        &mut conn,
        "MATCH (n:Person) SET n += null",
        "+= requires a map",
    );
}
