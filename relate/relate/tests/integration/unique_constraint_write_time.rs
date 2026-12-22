//! ADR-0765: a uniqueness constraint is checked at each write that gives an
//! entity a constrained value, against the state right after that write —
//! not once at the end of the statement. A duplicate a later clause would
//! repair still fails the statement, which writes nothing; a write whose
//! duplicate an earlier clause already removed still succeeds.

use crate::common;

use common::rows::{run, scalar_one};
use relate::Value;

/// The plain duplicate refusal of one constraint, captured from the engine
/// rather than restated: its text and binding class are what every
/// write-time refusal of that constraint must match.
struct Refusal {
    text: String,
    class: &'static str,
}

/// The refusal of `duplicate`, a plain create of a value the store already
/// holds under `constraint`.
fn baseline_refusal(conn: &mut relate::Connection, duplicate: &str, constraint: &str) -> Refusal {
    let error = common::rows::refused_literal(conn, duplicate);
    let text = error.to_string();
    assert!(
        text.contains("ConstraintValidationFailed") && text.contains(constraint),
        "unexpected error: {text}"
    );
    Refusal {
        text,
        class: relate::binding_error_metadata(&error).1,
    }
}

fn city_refusal(conn: &mut relate::Connection) -> Refusal {
    baseline_refusal(conn, "CREATE (:City {name: 'Paris'})", "uq_city_name")
}

fn person_refusal(conn: &mut relate::Connection) -> Refusal {
    baseline_refusal(conn, "CREATE (:Person {name: 'taken'})", "uq_person_name")
}

/// One `:City {name: 'Paris'}` and one `:Person {name: 'taken'}`, each
/// under a uniqueness constraint on `name`.
fn city_store() -> relate::Connection {
    let mut conn = common::fixtures::unique_constrained("uq_city_name", "City", "name");
    run(
        &mut conn,
        "CREATE CONSTRAINT uq_person_name FOR (n:Person) REQUIRE n.name IS UNIQUE",
    );
    run(
        &mut conn,
        "CREATE (:City {name: 'Paris'}), (:Person {name: 'taken'})",
    );
    conn
}

const STORE_NODES: i64 = 2;

fn count(conn: &mut relate::Connection) -> Value {
    scalar_one(conn, "MATCH (n) RETURN count(n)")
}

fn assert_refused(conn: &mut relate::Connection, query: &str, refusal: &Refusal) {
    let error = common::rows::refused_literal(conn, query);
    assert_eq!(
        relate::binding_error_metadata(&error).1,
        refusal.class,
        "{query}: {error}"
    );
    assert_eq!(error.to_string(), refusal.text, "{query}");
    assert_eq!(
        count(conn),
        Value::Int(STORE_NODES),
        "{query} wrote nothing"
    );
}

/// A duplicate created and then repaired by a later clause of the same
/// statement fails at the create, like a plain duplicate.
#[test]
fn a_duplicate_a_later_clause_repairs_still_fails() {
    let mut conn = city_store();
    let refusal = city_refusal(&mut conn);
    for query in [
        "CREATE (c:City {name: 'Paris'}) REMOVE c.name",
        "CREATE (c:City {name: 'Paris'}) SET c.name = 'Rome'",
        "CREATE (c:City {name: 'Paris'}) SET c.name = null",
        "CREATE (c:City {name: 'Paris'}) DETACH DELETE c",
        "CREATE (c:City {name: 'Paris'}) REMOVE c:City",
        "CREATE (c:Town {name: 'Paris'}) SET c:City REMOVE c.name",
        "MATCH (p:City) CREATE (c:City {name: 'Rome'}) SET c.name = 'Paris' SET c.name = 'Oslo'",
    ] {
        assert_refused(&mut conn, query, &refusal);
    }
}

/// Every row's write sees the earlier rows' writes: the second row's create
/// duplicates the first row's node even though a later clause deletes both.
#[test]
fn a_later_row_duplicates_an_earlier_rows_write() {
    let mut conn = city_store();
    let refusal = person_refusal(&mut conn);
    for query in [
        "UNWIND [1, 2] AS i CREATE (c:Person {name: 'zz'}) DETACH DELETE c",
        "UNWIND [1, 2] AS i CREATE (c:Person {name: 'zz'}) REMOVE c.name",
        "UNWIND ['a', 'b'] AS x CREATE (c:Person {name: x}) SET c.name = 'same' REMOVE c.name",
    ] {
        assert_refused(&mut conn, query, &refusal);
    }
}

/// The controls: writes whose value no other live entity holds when they
/// land are accepted.
#[test]
fn writes_without_a_duplicate_at_the_write_succeed() {
    let mut conn = city_store();
    run(
        &mut conn,
        "MATCH (c:City {name: 'Paris'}) DETACH DELETE c CREATE (:City {name: 'Paris'})",
    );
    assert_eq!(count(&mut conn), Value::Int(STORE_NODES));
    run(&mut conn, "CREATE (c:City {name: 'Rome'}) REMOVE c.name");
    run(
        &mut conn,
        "UNWIND [1, 2] AS i CREATE (c:Person {name: 'zz' + i}) DETACH DELETE c",
    );
    // A value moved away first frees it for a later write.
    run(
        &mut conn,
        "MATCH (c:City {name: 'Paris'}) SET c.name = 'Lyon' CREATE (:City {name: 'Paris'})",
    );
    // A node's own value never conflicts with itself.
    run(
        &mut conn,
        "MATCH (c:City {name: 'Paris'}) SET c.name = 'Paris'",
    );
    run(
        &mut conn,
        "MATCH (c:City {name: 'Lyon'}) SET c += {name: 'Lyon'}",
    );
    // A removal never violates.
    run(&mut conn, "MATCH (c:City {name: 'Lyon'}) REMOVE c.name");
    assert_eq!(
        common::rows::column_strings(
            &mut conn,
            "MATCH (c:City) WHERE c.name IS NOT NULL RETURN c.name ORDER BY c.name"
        ),
        vec!["Paris".to_string()]
    );
}

/// Inside an explicit transaction each statement closes its own writes: a
/// refused statement fails the transaction, and the duplicate is never
/// committed.
#[test]
fn explicit_transaction_statement_fails_at_the_write() {
    let mut conn = city_store();
    let refusal = city_refusal(&mut conn);
    conn.begin().unwrap();
    run(&mut conn, "CREATE (:City {name: 'Rome'})");
    let error =
        common::rows::refused_literal(&mut conn, "CREATE (c:City {name: 'Rome'}) REMOVE c.name");
    assert_eq!(relate::binding_error_metadata(&error).1, refusal.class);
    assert_eq!(error.to_string(), refusal.text);
    conn.rollback().expect("a failed transaction rolls back");
    assert_eq!(count(&mut conn), Value::Int(STORE_NODES));
}

/// Relationship uniqueness is checked at the write the same way.
#[test]
fn relationship_uniqueness_is_checked_at_the_write() {
    let mut conn = common::fixtures::connection();
    run(
        &mut conn,
        "CREATE CONSTRAINT uq_r FOR ()-[r:R]-() REQUIRE r.k IS UNIQUE",
    );
    run(&mut conn, "CREATE (:A)-[:R {k: 1}]->(:B)");
    let error = common::rows::refused_literal(
        &mut conn,
        "MATCH (a:A), (b:B) CREATE (a)-[r:R {k: 1}]->(b) SET r.k = 2",
    );
    assert!(error.to_string().contains("uq_r"), "{error}");
    run(
        &mut conn,
        "MATCH (a:A), (b:B) CREATE (a)-[r:R {k: 3}]->(b) SET r.k = 2",
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH ()-[r:R]->() RETURN count(r)"),
        Value::Int(2)
    );
}

/// The property writes one SET applies to one entity land together: a
/// composite key may pass through an intermediate duplicate inside them,
/// whether spelled as consecutive items, a map replace or a map merge.
#[test]
fn one_entitys_set_items_are_judged_together() {
    for set in [
        "SET n.k1 = 'v3', n.k2 = 'v4'",
        "SET n = {k1: 'v3', k2: 'v4'}",
        "SET n += {k1: 'v3', k2: 'v4'}",
    ] {
        let mut conn = common::fixtures::connection();
        run(
            &mut conn,
            "CREATE CONSTRAINT l_k FOR (n:L) REQUIRE (n.k1, n.k2) IS UNIQUE",
        );
        run(
            &mut conn,
            "CREATE (:L {k1: 'v1', k2: 'v2'}), (:L {k1: 'v3', k2: 'v2'})",
        );
        run(&mut conn, &format!("MATCH (n:L {{k1: 'v1'}}) {set}"));
        assert_eq!(
            scalar_one(
                &mut conn,
                "MATCH (n:L {k1: 'v3', k2: 'v4'}) RETURN count(n)"
            ),
            Value::Int(1),
            "{set}"
        );
    }
}
