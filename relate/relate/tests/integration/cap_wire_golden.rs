//! Golden wire shape of the four cap refusals the engine raises as bare
//! text payloads: value depth, traversal depth, query size and nesting
//! depth. Each is pinned at `N + 1` by the exact message text, the Neo4j
//! code, the GQLSTATUS, the stage and the text a trust boundary shows
//! (`client_message`). The shape is the public error contract: a change to
//! how these refusals are classified internally must leave every line
//! here byte-identical.

use crate::common;

use relate::{
    binding_error_metadata, error_info, Error, ErrorInfo, ErrorStage, MAX_TRAVERSAL_DEPTH,
    MAX_VALUE_DEPTH,
};
use relate_error::client_message;
use relate_parser::parser::MAX_QUERY_BYTES;

const SYNTAX_CODE: &str = "Neo.ClientError.Statement.SyntaxError";
const SEMANTIC_CODE: &str = "Neo.ClientError.Statement.SemanticError";

/// What a surface shows for one refusal.
struct Golden {
    /// The first line of the engine's Display text.
    message_head: &'static str,
    /// The first line of what a trust boundary shows (`client_message`):
    /// the headline with the position suffix a located error carries.
    client_head: &'static str,
    /// The engine's one classification: code, GQLSTATUS, stage, retryable.
    info: ErrorInfo,
    /// The C ABI / language bindings' `(kind, class)` pair.
    binding: (&'static str, &'static str),
}

fn assert_golden(error: &Error, golden: &Golden) {
    assert_eq!(error_info(error), golden.info, "{error}");
    let message = error.to_string();
    let head = message.lines().next().expect("a message line");
    assert_eq!(head, golden.message_head);
    assert_eq!(binding_error_metadata(error), golden.binding);
    let shown = client_message(error);
    assert_eq!(shown.lines().next().unwrap(), golden.client_head);
}

#[test]
fn traversal_depth_refusal_wire_shape() {
    let error = common::fixtures::connection()
        .query(&format!(
            "MATCH (a)-[*1..{}]->(b) RETURN count(*) AS n",
            u64::from(MAX_TRAVERSAL_DEPTH) + 1
        ))
        .unwrap_err();
    assert_golden(
        &error,
        &Golden {
            message_head: "syntax error: TraversalDepthExceeded: This query allows paths up to 501 hops. This is a safety limit protecting against excessive traversal (not a database limit) — lower the path bound, or raise the traversal-depth limit (up to 10000).",
            client_head: "syntax error: TraversalDepthExceeded: This query allows paths up to 501 hops. This is a safety limit protecting against excessive traversal (not a database limit) — lower the path bound, or raise the traversal-depth limit (up to 10000).",
            info: ErrorInfo {
                neo4j_code: SYNTAX_CODE,
                gql_status: "42N06",
                stage: ErrorStage::Compile,
                retryable: false,
            },
            binding: ("SyntaxError", "SyntaxError"),
        },
    );
}

#[test]
fn value_depth_refusal_wire_shape() {
    let error = common::fixtures::connection()
        .query(&format!(
            "RETURN reduce(acc = [], x IN range(1, {MAX_VALUE_DEPTH}) | [acc]) AS r"
        ))
        .unwrap_err();
    assert_golden(
        &error,
        &Golden {
            message_head: "ValueDepthExceeded: value nesting exceeds 500 levels; container nesting compounds per level (security limit).",
            client_head: "ValueDepthExceeded: value nesting exceeds 500 levels; container nesting compounds per level (security limit).",
            info: ErrorInfo {
                neo4j_code: SEMANTIC_CODE,
                gql_status: "42000",
                stage: ErrorStage::Runtime,
                retryable: false,
            },
            binding: ("SemanticError", "SemanticError"),
        },
    );
}

#[test]
fn query_size_refusal_wire_shape() {
    let error = common::fixtures::connection()
        .query(&format!("RETURN 1{}", " ".repeat(MAX_QUERY_BYTES)))
        .unwrap_err();
    assert_golden(
        &error,
        &Golden {
            message_head: "syntax error: query text of 4194312 bytes exceeds the maximum query size of 4194304 bytes",
            client_head: "syntax error: query text of 4194312 bytes exceeds the maximum query size of 4194304 bytes",
            info: ErrorInfo {
                neo4j_code: SYNTAX_CODE,
                gql_status: "42N06",
                stage: ErrorStage::Compile,
                retryable: false,
            },
            binding: ("SyntaxError", "SyntaxError"),
        },
    );
}

#[test]
fn nesting_depth_refusal_wire_shape() {
    let error = common::fixtures::connection()
        .query(&format!("RETURN {}1{}", "(".repeat(600), ")".repeat(600)))
        .unwrap_err();
    assert_golden(
        &error,
        &Golden {
            message_head: "syntax error: parse error: maximum nesting depth of 500 exceeded",
            client_head: "syntax error: parse error: maximum nesting depth of 500 exceeded (line 1, column 508 (offset: 507))",
            info: ErrorInfo {
                neo4j_code: SYNTAX_CODE,
                gql_status: "42N06",
                stage: ErrorStage::Compile,
                retryable: false,
            },
            binding: ("SyntaxError", "SyntaxError"),
        },
    );
}
