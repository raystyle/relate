//! The boolean-requiring sites' error *classes* split on whether the type is
//! statically known, which is how live Neo4j splits them (re-probed
//! 2026-12-04 on Neo4j 2026.10.2):
//!
//! - a statically non-boolean predicate (`WHERE 1`) and an entity variable
//!   in a predicate position (`WHERE n`) are compile-time rejections —
//!   `Neo.ClientError.Statement.SyntaxError`, GQLSTATUS `42N06`. Live's
//!   own sentence for both is the `Type mismatch: expected Boolean but
//!   was <Type>` one; the literal spelling keeps the planner's pinned
//!   Relate sentence, the entity variable answers the front's
//!   reference sentence (re-pinned 2026-12-04 — live moved off the
//!   2026-11-10 probe's per-row answer for the projected-list shapes
//!   below);
//! - a projected list in a quantifier's `WHERE` is statically known too:
//!   the compile-time list coercion, `SyntaxError` (re-pinned
//!   2026-12-04);
//! - a value whose type is only known per row (a property read in the
//!   quantifier's `WHERE`) stays the runtime argument-type rejection —
//!   `Neo.ClientError.Statement.TypeError`, GQLSTATUS `22G03`.

use crate::common;

use common::fixtures::connection;
use common::rows::error_class_literal;

/// The planner's static predicate rejections are front-end rejections and
/// carry Neo4j's SyntaxError class. Each row carries the exact message
/// fragment its own site produces, so the statements are not
/// interchangeable — a rejection from the wrong site fails its row.
#[test]
fn static_boolean_rejections_classify_as_syntax_error() {
    let mut conn = connection();
    for (query, fragment) in [
        ("MATCH (n) WHERE 1 RETURN n", "predicate requires a boolean"),
        (
            "MATCH (n) WHERE n RETURN n",
            "expected Boolean but was Node",
        ),
    ] {
        assert_eq!(
            error_class_literal(&mut conn, query),
            "SyntaxError",
            "{query}"
        );
        let error = conn.query(query).unwrap_err();
        assert!(error.to_string().contains(fragment), "{query}: {error}");
        let info = relate::error_info(&error);
        assert_eq!(
            info.neo4j_code, "Neo.ClientError.Statement.SyntaxError",
            "{query}: {error}"
        );
        assert_eq!(info.gql_status, "42N06", "{query}: {error}");
    }
}

/// A statically-known list in a quantifier's `WHERE` — a variable
/// projected from a list literal — is the compile-time list coercion
/// (live 2026.10.2, probed 2026-12-04; the 2026-11-10 probe's runtime
/// TypeError answer is stale), while a value whose type is only known
/// per row (a property read there) keeps the runtime TypeError class
/// (the executor's `bool_or_null`).
#[test]
fn projected_quantifier_predicates_split_on_static_knowledge() {
    let mut conn = connection();
    let projected = "WITH [1, 2] AS xs RETURN all(x IN [1, 2] WHERE xs) AS r";
    assert_eq!(
        error_class_literal(&mut conn, projected),
        "SyntaxError",
        "{projected}"
    );
    let error = conn.query(projected).unwrap_err();
    assert!(
        error.to_string().contains("Coercion of list to boolean"),
        "{projected}: {error}"
    );
    // The per-row half: a property read in the quantifier's `WHERE`
    // keeps the runtime TypeError (the executor's `bool_or_null`) — the
    // row is what decides it, so the graph holds one.
    conn.query("CREATE (:Person {x: 1})").unwrap();
    let per_row = "MATCH (n:Person) RETURN all(x IN [1, 2] WHERE n.x) AS r";
    assert_eq!(
        error_class_literal(&mut conn, per_row),
        "TypeError",
        "{per_row}"
    );
    let error = conn.query(per_row).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("quantifier WHERE requires a boolean"),
        "{per_row}: {error}"
    );
    let info = relate::error_info(&error);
    assert_eq!(
        info.neo4j_code, "Neo.ClientError.Statement.TypeError",
        "{per_row}: {error}"
    );
    assert_eq!(info.gql_status, "22G03", "{per_row}: {error}");
}
