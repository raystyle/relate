//! Write-path runtime validation: the data exceptions a CREATE/MERGE raises
//! when the row it materializes against is wrong — as opposed to the
//! compile-time pattern-shape rules in `match_shape_validation.rs`.

use crate::common;

use common::fixtures::connection;
use common::rows::{assert_rejected, error_class_literal, run, scalar_one};
use relate::Value;

// ---- 22N01: a CREATE/MERGE endpoint the row binds to null ----

/// Neo4j 2026.10.1 under Cypher 25 raises 22G03 under the ArgumentError
/// class ("Failed to create relationship …, node … is missing") for a
/// relationship pattern whose node position is already bound to null — in
/// CREATE and in MERGE alike. Neither spelling may silently create a fresh
/// node (and, for MERGE, a relationship) instead. Probed 2026-11-10.
#[test]
fn null_bound_create_and_merge_endpoints_is_an_argument_error() {
    let mut conn = connection();
    run(&mut conn, "CREATE ({uid: 'a'})");
    run(&mut conn, "CREATE ({uid: 'b'})");
    for query in [
        // The harness's start-point / end-point scenarios.
        "MATCH (a {uid: 'a'}), (b {uid: 'b'}) \
         OPTIONAL MATCH (b)-[:LINK_TO]->(c) \
         CREATE (b)-[:LINK_TO]->(a) \
         CREATE (c)-[r:MISSING_C]->(a)",
        "MATCH (a {uid: 'a'}), (b {uid: 'b'}) \
         OPTIONAL MATCH (b)-[:LINK_TO]->(c) \
         CREATE (b)-[:LINK_TO]->(a) \
         CREATE (a)-[r:MISSING_C]->(c)",
        "OPTIONAL MATCH (m:Missing) WITH m MERGE (m)-[:R]->(:Node)",
        "OPTIONAL MATCH (m:Missing) WITH m MERGE (:Node)-[:R]->(m)",
    ] {
        assert_rejected(
            &mut conn,
            query,
            "Expected the value NULL to be of type NODE",
        );
        assert_eq!(
            error_class_literal(&mut conn, query),
            "ArgumentError",
            "{query}"
        );
    }
    // Nothing was created by the failed statements.
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n) RETURN count(*)"),
        Value::Int(2)
    );
}

/// REL8-1813: a *variable-rooted* property target whose value is not an
/// entity is the runtime type error live reports (CIP-131 [15]/[16] —
/// `SET n[x][y] = 1` where `n[x]` is a string, its parenthesized spelling,
/// and the REMOVE twin), while a *general target expression* keeps the
/// pinned compile-time SyntaxError class (`Set.feature` "An assignment
/// target expression that is an integer is a semantic error").
#[test]
fn a_variable_rooted_non_entity_write_target_is_a_runtime_type_error() {
    let mut conn = connection();
    run(&mut conn, "CREATE (:Item {a: 'hello'})");
    for query in [
        "MATCH (n:Item) WITH n, 'a' AS x, 'b' AS y SET n[x][y] = 1 RETURN n",
        "MATCH (n:Item) WITH n, 'a' AS x, 'b' AS y SET (n[x])[y] = 1 RETURN n",
        "MATCH (n:Item) WITH n, 'a' AS x, 'b' AS y REMOVE n[x][y] RETURN n",
    ] {
        assert_eq!(
            error_class_literal(&mut conn, query),
            "TypeError",
            "a variable-rooted non-entity target is a runtime type error: {query}"
        );
    }
    // The pinned general-expression shape keeps its compile-time class:
    // the target is not rooted in a variable, so the fault is static.
    assert_eq!(
        error_class_literal(
            &mut conn,
            "MATCH (n:Item) SET (CASE WHEN true THEN 42 END).name = 'x' RETURN count(*)"
        ),
        "SyntaxError",
        "a general target expression keeps the pinned SyntaxError class"
    );
}

/// A statically non-map map-form SET source is the compile-time
/// rejection live Neo4j 2026.10 reports (22NB1, `Type mismatch: expected
/// to be MAP, NODE or RELATIONSHIP but was 'INTEGER'`), whatever the
/// rows: a present target, a null target whose item payload the runtime
/// would skip, and a property read off an entity (`'ANY'`: a stored value
/// is never a map). Each query runs twice so the plan-cache spelling (its
/// literals replaced by placeholders) answers the same, and nothing is
/// written. A source that can be a map keeps its runtime admission.
#[test]
fn a_statically_non_map_set_source_is_a_compile_time_error() {
    let mut conn = connection();
    run(
        &mut conn,
        "CREATE (:Person {name: 'x'}), (:Holder {lbl: 1})",
    );
    for (query, kind) in [
        ("MATCH (n:Person) SET n = 1/0", "INTEGER"),
        ("MATCH (n:Person) SET n += 'x'", "STRING"),
        ("OPTIONAL MATCH (n:Nobody) SET n = 1 RETURN n", "INTEGER"),
        ("MATCH (h:Holder) MATCH (n:Person) SET n = h.lbl", "ANY"),
        (
            "MATCH (h:Holder) OPTIONAL MATCH (n:Nobody) SET n = h.lbl RETURN n",
            "ANY",
        ),
    ] {
        for _ in 0..2 {
            assert_rejected(
                &mut conn,
                query,
                &format!("expected to be MAP, NODE or RELATIONSHIP but was '{kind}'"),
            );
            assert_eq!(
                error_class_literal(&mut conn, query),
                "SyntaxError",
                "{query}"
            );
        }
    }
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Person) RETURN n.name"),
        Value::String("x".into())
    );
    // A possibly-map source still applies at runtime.
    run(
        &mut conn,
        "MATCH (n:Person), (h:Holder) SET n = properties(h)",
    );
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Person) RETURN n.lbl"),
        Value::Int(1)
    );
    // A null source keeps its per-row runtime admission on a present target.
    assert_eq!(
        error_class_literal(&mut conn, "MATCH (n:Person) SET n += null"),
        "TypeError"
    );
}
