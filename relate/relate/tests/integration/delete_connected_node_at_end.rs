//! ADR-0760: a non-`DETACH` `DELETE`'s connected-node check runs when the
//! statement's writes close, not at the delete — a later clause of the same
//! statement may delete the relationships that made the node delete a
//! violation. A node still related at the end fails with the unchanged
//! `DeleteConnectedNode` refusal and the statement writes nothing.

use crate::common;

use common::rows::{run, scalar_one};
use relate::Value;

const CLASS: &str = "ConstraintVerificationFailed";

/// The plain still-related refusal, captured from the engine rather than
/// restated: one `MATCH (a:A) DELETE a` over a related `:A`, whose class and
/// error kind are pinned here, so every other refusal in this file is
/// compared against the text the engine itself produced. The store is left
/// unchanged by the refused statement.
fn baseline_refusal(conn: &mut relate::Connection) -> String {
    let error = common::rows::refused_literal(conn, "MATCH (a:A) DELETE a");
    common::rows::assert_error_class(&error, CLASS, "MATCH (a:A) DELETE a");
    let text = error.to_string();
    assert!(
        text.contains("DeleteConnectedNode"),
        "unexpected error: {text}"
    );
    text
}

fn counts(conn: &mut relate::Connection) -> (Value, Value) {
    (
        scalar_one(conn, "MATCH (n) RETURN count(n)"),
        scalar_one(conn, "MATCH ()-[r]->() RETURN count(r)"),
    )
}

/// Both orderings of a node delete and its relationship delete answer:
/// node-first (the commit-time check, ADR-0760) and the relationship-first
/// control that always did.
#[test]
fn either_delete_order_deletes_the_node_and_its_relationship() {
    for (order, tail) in [
        ("node first", "DELETE a DELETE r"),
        ("relationship first", "DELETE r DELETE a"),
    ] {
        let mut conn = common::fixtures::connection();
        let result = run(
            &mut conn,
            &format!("CREATE (a:S)-[:R]->(b:S) WITH a, b MATCH (a)-[r]->(b) {tail} RETURN 1 AS x"),
        );
        assert_eq!(
            common::rows::first_column(&result),
            vec![Value::Int(1)],
            "{order}"
        );
        assert_eq!(counts(&mut conn), (Value::Int(1), Value::Int(0)), "{order}");
        // The same shape over committed data, so the delete counters report.
        run(&mut conn, "CREATE (:A)-[:R]->(:B)");
        let result = run(&mut conn, &format!("MATCH (a:A)-[r]->(:B) {tail}"));
        assert_eq!(result.stats.nodes_deleted, 1, "{order}");
        assert_eq!(result.stats.relationships_deleted, 1, "{order}");
        assert_eq!(counts(&mut conn), (Value::Int(2), Value::Int(0)), "{order}");
    }
}

#[test]
fn a_node_still_related_at_the_end_fails_and_writes_nothing() {
    let mut conn = common::fixtures::connection();
    run(&mut conn, "CREATE (a:A)-[:R1]->(b:B), (b)-[:R2]->(a)");
    let refusal = baseline_refusal(&mut conn);
    assert_eq!(counts(&mut conn), (Value::Int(2), Value::Int(2)));
    // A later clause deleting only one of the node's relationships leaves
    // it related at the end: the same refusal, nothing written.
    let query = "MATCH (a:A)-[r:R1]->() DELETE a DELETE r";
    common::rows::assert_ce_rejection(&mut conn, query, &refusal, CLASS);
    assert_eq!(counts(&mut conn), (Value::Int(2), Value::Int(2)), "{query}");
}

#[test]
fn detach_delete_never_refuses() {
    let mut conn = common::fixtures::connection();
    run(&mut conn, "CREATE (a:A)-[:R1]->(b:B), (b)-[:R2]->(a)");
    let result = run(&mut conn, "MATCH (a:A) DETACH DELETE a");
    assert_eq!(result.stats.nodes_deleted, 1);
    assert_eq!(result.stats.relationships_deleted, 2);
    assert_eq!(counts(&mut conn), (Value::Int(1), Value::Int(0)));
}

/// Inside an explicit transaction the statement closes its own writes: a
/// statement that repairs its node delete in a later clause succeeds and
/// commits.
#[test]
fn explicit_transaction_statements_close_the_check_per_statement() {
    let mut conn = common::fixtures::connection();
    run(&mut conn, "CREATE (:A)-[:R]->(:B)");
    conn.begin().unwrap();
    run(
        &mut conn,
        "MATCH (a:A)-[r]->() DELETE a DELETE r RETURN count(*) AS c",
    );
    conn.commit().unwrap();
    assert_eq!(counts(&mut conn), (Value::Int(1), Value::Int(0)));
}
