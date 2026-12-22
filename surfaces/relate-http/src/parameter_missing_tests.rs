//! ADR-0308 on the HTTP Query API: a statement that references a parameter
//! missing from `parameters` is a 400 with `42N02`, never a `null` row.

use super::tests::{db, dispatch, post, txs, OPEN};
use crate::v2_envelope::tests::body_json;

#[test]
fn a_missing_parameter_is_400_with_42n02() {
    let db = db();
    let reply = dispatch(
        &db,
        &post("neo4j", r#"{"statement": "RETURN $p AS p"}"#),
        OPEN,
        &txs(),
    );
    assert_eq!(reply.status, 400);
    let body = body_json(&reply);
    assert_eq!(body["errors"][0]["code"], "42N02");
    assert_eq!(
        body["errors"][0]["message"],
        "semantic error: ParameterMissing: Expected parameter(s): p"
    );

    // Supplied — even as null — the statement runs.
    let reply = dispatch(
        &db,
        &post(
            "neo4j",
            r#"{"statement": "RETURN $p AS p", "parameters": {"p": null}}"#,
        ),
        OPEN,
        &txs(),
    );
    assert_eq!(reply.status, 200, "{}", body_json(&reply));
}

/// ADR-0824: a located rejection carries the Neo4j suffix in its message and
/// the structured `position` beside it; an unlocated one has no `position`.
#[test]
fn a_located_rejection_carries_the_suffix_and_a_position_member() {
    let db = db();
    let reply = dispatch(
        &db,
        &post("neo4j", r#"{"statement": "RETURN 1 AND 2"}"#),
        OPEN,
        &txs(),
    );
    assert_eq!(reply.status, 400);
    let error = &body_json(&reply)["errors"][0];
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .ends_with("(line 1, column 8 (offset: 7))"),
        "{error}"
    );
    assert_eq!(
        error["position"],
        serde_json::json!({"line": 1, "column": 8, "offset": 7})
    );
    let reply = dispatch(
        &db,
        &post("neo4j", r#"{"statement": "RETURN $p AS p"}"#),
        OPEN,
        &txs(),
    );
    assert!(body_json(&reply)["errors"][0].get("position").is_none());
}
