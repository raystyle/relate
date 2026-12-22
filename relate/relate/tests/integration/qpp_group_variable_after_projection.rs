//! End-to-end pins for a quantified-path group variable declared inside a
//! subquery expression in an aggregating or DISTINCT projection's `WHERE` /
//! `ORDER BY`, reusing a name the projection dropped (REL8-3155):
//! `MATCH (n3) WITH count(*) AS w WHERE EXISTS { MATCH ((n3)…){1} }`. The
//! body re-evaluates over the projected row, where `n3` is gone, so the
//! group variable is a fresh declaration, not a reuse of a bound name.
//! Live 2026.10.1 accepts every shape here and returns `w = 14` on the
//! fixture. A name the projection still carries, a non-aggregating
//! projection, and a body pattern in a plain `MATCH … WHERE` stay rejected.

use crate::common;

use common::fixtures::connection;
use common::rows::{err_text, rows};
use relate::{Connection, Value};

const QPP: &str = "(n17:Movie)((n3:Movie)<-[:DIRECTED]-(n4:Person)){1}(n20:Person)";

fn fixture() -> Connection {
    let mut c = connection();
    c.query("UNWIND range(1, 14) AS i CREATE (:Person {id: i})")
        .unwrap();
    c.query("MATCH (p:Person {id: 1}) CREATE (p)-[:DIRECTED]->(:Movie)")
        .unwrap();
    c
}

fn fourteen() -> Vec<Vec<Value>> {
    vec![vec![Value::Int(14)]]
}

/// The ticket's query, exactly.
#[test]
fn an_exists_qpp_declares_a_group_variable_an_aggregate_projection_dropped() {
    let mut c = fixture();
    assert_eq!(
        rows(
            &mut c,
            "MATCH (n3:Person) WITH count(*) AS w
             WHERE EXISTS { MATCH (n17:Movie)((n3:Movie)<-[:DIRECTED]-(n4:Person)){1}(n20:Person) }
             RETURN w"
        ),
        fourteen()
    );
}

/// The same declaration under every subquery-expression kind and every
/// dropping projection shape, in `WHERE` and in `ORDER BY`.
#[test]
fn every_subquery_kind_and_dropping_projection_accepts_the_group_variable() {
    let mut c = fixture();
    let queries = [
        format!("MATCH (n3:Person) WITH count(*) AS w WHERE COUNT {{ MATCH {QPP} }} > 0 RETURN w"),
        format!(
            "MATCH (n3:Person) WITH count(*) AS w \
             WHERE size(COLLECT {{ MATCH {QPP} RETURN n20 }}) > 0 RETURN w"
        ),
        format!(
            "MATCH (n3:Person) WITH DISTINCT n3.id AS k \
             WHERE EXISTS {{ MATCH {QPP} }} RETURN count(*) AS c"
        ),
        format!(
            "MATCH (n3:Person) WITH DISTINCT n3 AS k \
             WHERE EXISTS {{ MATCH {QPP} }} RETURN count(*) AS c"
        ),
        format!(
            "MATCH (n3:Person) WITH n3.id AS k, count(*) AS w \
             WHERE EXISTS {{ MATCH {QPP} }} RETURN count(*) AS c"
        ),
        format!("MATCH (n3:Person) WITH count(*) AS w ORDER BY EXISTS {{ MATCH {QPP} }} RETURN w"),
        format!("MATCH (n3:Person) RETURN count(*) AS w ORDER BY COUNT {{ MATCH {QPP} }}"),
        format!(
            "MATCH (n3:Person) WITH count(*) AS w \
             WHERE [x IN [1] WHERE EXISTS {{ MATCH {QPP} }}] <> [] RETURN w"
        ),
        "MATCH (n3:Person) WITH count(*) AS w \
         WHERE EXISTS { MATCH (n17:Movie)((a)-[n3:DIRECTED]-(b)){1} } RETURN w"
            .to_string(),
    ];
    for query in &queries {
        assert_eq!(rows(&mut c, query), fourteen(), "{query}");
    }
}

/// A later `MATCH` after the aggregating projection declares the group
/// variable afresh too.
#[test]
fn a_later_match_qpp_declares_the_dropped_name() {
    let mut c = fixture();
    assert_eq!(
        rows(
            &mut c,
            &format!("MATCH (n3:Person) WITH count(*) AS w MATCH {QPP} RETURN w, count(*) AS c")
        ),
        vec![vec![Value::Int(14), Value::Int(1)]]
    );
}

/// A name the projection still carries is bound in the body's scope, so a
/// group variable reusing it stays rejected, renamed or not; so does every
/// non-aggregating projection (it keeps the incoming scope) and a plain
/// `MATCH … WHERE`.
#[test]
fn a_still_bound_name_stays_rejected_as_a_group_variable() {
    let mut c = fixture();
    let queries = [
        format!("MATCH (n3:Person) WITH n3, count(*) AS w WHERE EXISTS {{ MATCH {QPP} }} RETURN w"),
        "MATCH (n3:Person) WITH n3 AS m, count(*) AS w \
         WHERE EXISTS { MATCH (n17:Movie)((m:Movie)<-[:DIRECTED]-(n4:Person)){1}(n20:Person) } \
         RETURN count(*) AS c"
            .to_string(),
        format!(
            "MATCH (n3:Person) WITH 1 AS w WHERE EXISTS {{ MATCH {QPP} }} RETURN count(*) AS c"
        ),
        format!("MATCH (n3:Person) WITH * WHERE EXISTS {{ MATCH {QPP} }} RETURN count(*) AS c"),
        format!("MATCH (n3:Person) WHERE EXISTS {{ MATCH {QPP} }} RETURN count(*) AS c"),
    ];
    for query in &queries {
        assert!(
            err_text(c.query(query)).contains("GroupVariableReuse"),
            "{query}"
        );
    }
}

/// A direct read of the dropped name inside the body is still undefined:
/// the projection's row no longer carries it.
#[test]
fn a_body_read_of_the_dropped_name_stays_undefined() {
    let mut c = fixture();
    assert!(err_text(c.query(
        "MATCH (n3:Person) WITH count(*) AS w WHERE EXISTS { MATCH (x:Movie) WHERE x = n3 } RETURN w"
    ))
    .contains("not defined"));
}
