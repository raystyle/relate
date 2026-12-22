//! MERGE action clauses: the same kind may repeat after one MERGE
//! (`ON CREATE SET … ON CREATE SET …`, likewise `ON MATCH SET`), and every
//! clause applies in written order — the openCypher grammar's
//! `(ON CREATE SET … | ON MATCH SET …)*`. The parser once kept only the
//! last clause of a repeated kind, silently dropping the earlier items.
//! Every expectation here is what live Neo4j 2026.10 answers.

use crate::common;

use common::fixtures::connection;
use common::rows::run;
use relate::Value;

/// The created node carries the properties of both repeated `ON CREATE SET`
/// clauses (the first reported shape).
#[test]
fn repeated_on_create_set_clauses_both_apply() {
    let mut c = connection();
    let r = run(
        &mut c,
        "MERGE (n:N {k: 1}) \
         ON CREATE SET n.a = 1 ON CREATE SET n.b = 2 \
         RETURN n.a AS a, n.b AS b",
    );
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], Value::Int(1));
    assert_eq!(r.rows[0][1], Value::Int(2));
}

/// The matched node carries the properties of both repeated `ON MATCH SET`
/// clauses (the second reported shape: the node exists, so the create arm
/// never fires).
#[test]
fn repeated_on_match_set_clauses_both_apply() {
    let mut c = connection();
    let r = run(
        &mut c,
        "CREATE (:N {k: 1}) \
         WITH 1 AS one \
         MERGE (n:N {k: 1}) \
         ON MATCH SET n.a = 1 ON MATCH SET n.b = 2 \
         RETURN n.a AS a, n.b AS b",
    );
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], Value::Int(1));
    assert_eq!(r.rows[0][1], Value::Int(2));
}

/// A merged relationship's repeated `ON CREATE SET` clauses both apply (the
/// third reported shape).
#[test]
fn repeated_on_create_set_clauses_both_apply_on_a_relationship() {
    let mut c = connection();
    let r = run(
        &mut c,
        "CREATE (x:A), (y:B) \
         WITH x, y \
         MERGE (x)-[r:R]->(y) \
         ON CREATE SET r.a = 1 ON CREATE SET r.b = 2 \
         RETURN r.a AS a, r.b AS b",
    );
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], Value::Int(1));
    assert_eq!(r.rows[0][1], Value::Int(2));
}

/// Two repeated clauses assigning the same property apply in order, so the
/// later clause's value is the one that stands — the same order one SET
/// clause's comma-separated items take.
#[test]
fn repeated_on_create_set_clauses_apply_in_written_order() {
    let mut c = connection();
    let r = run(
        &mut c,
        "MERGE (m:M {k: 1}) \
         ON CREATE SET m.p = 'first' ON CREATE SET m.p = 'second' \
         RETURN m.p AS p",
    );
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0][0], Value::String("second".into()));
}

/// Interleaved kinds keep their own accumulation: an `ON MATCH SET` between
/// two `ON CREATE SET` clauses drops neither. On the create path both
/// `ON CREATE` items apply and the `ON MATCH` item does not; a second merge
/// that matches fires the `ON MATCH` item and does not re-fire the create
/// items.
#[test]
fn interleaved_action_kinds_keep_their_own_accumulation() {
    let mut c = connection();
    let query = "MERGE (t:T {k: 1}) \
                 ON CREATE SET t.x = 1 ON MATCH SET t.y = 2 ON CREATE SET t.z = 3 \
                 RETURN t.x AS x, t.y AS y, t.z AS z";
    let created = run(&mut c, query);
    assert_eq!(created.rows.len(), 1);
    assert_eq!(created.rows[0][0], Value::Int(1));
    assert_eq!(created.rows[0][1], Value::Null);
    assert_eq!(created.rows[0][2], Value::Int(3));

    let matched = run(&mut c, query);
    assert_eq!(matched.rows.len(), 1);
    assert_eq!(matched.rows[0][0], Value::Int(1));
    assert_eq!(matched.rows[0][1], Value::Int(2));
    assert_eq!(matched.rows[0][2], Value::Int(3));
}
