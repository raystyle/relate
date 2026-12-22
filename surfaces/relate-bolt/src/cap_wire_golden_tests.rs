//! Golden Bolt FAILURE shape of the four cap refusals the engine raises as
//! bare text payloads (value depth, traversal depth, query size, nesting
//! depth): the Neo4j code and the message a driver sees. The
//! shape is the public error contract; an internal change to how the
//! refusals are classified must leave it byte-identical.

use relate::{ErrorStage, MAX_TRAVERSAL_DEPTH, MAX_VALUE_DEPTH};

use crate::cap_boundary_tests::QUERY_CAP;
use crate::packstream::Pack;
use crate::requests::Message;
use crate::testutil::{
    connected_client, failure_map, field, read_msg, send_pull, send_run, success_map,
};

/// Drive `statement` to its FAILURE: a compile-stage refusal fails the RUN,
/// a runtime one the PULL.
fn failure_of(statement: &str, stage: ErrorStage) -> Pack {
    let mut client = connected_client();
    send_run(&mut client, statement);
    let reply = read_msg(&mut client);
    match stage {
        ErrorStage::Compile => failure_map(reply),
        ErrorStage::Runtime | ErrorStage::Internal => {
            success_map(reply);
            send_pull(&mut client, Message::Pull, vec![("n", Pack::Int(-1))]);
            failure_map(read_msg(&mut client))
        }
    }
}

fn assert_failure(statement: &str, stage: ErrorStage, code: &str, message_head: &str) {
    let failure = failure_of(statement, stage);
    assert_eq!(field(&failure, "code"), code);
    let message = field(&failure, "message");
    assert_eq!(message.lines().next().unwrap(), message_head);
}

const SYNTAX: &str = "Neo.ClientError.Statement.SyntaxError";

#[test]
fn traversal_depth_failure_shape() {
    assert_failure(
        &format!(
            "MATCH (a)-[*1..{}]->(b) RETURN count(*) AS n",
            u64::from(MAX_TRAVERSAL_DEPTH) + 1
        ),
        ErrorStage::Compile,
        SYNTAX,
        "syntax error: TraversalDepthExceeded: This query allows paths up to 501 hops. This is a safety limit protecting against excessive traversal (not a database limit) — lower the path bound, or raise the traversal-depth limit (up to 10000).",
    );
}

#[test]
fn value_depth_failure_shape() {
    assert_failure(
        &format!("RETURN reduce(acc = [], x IN range(1, {MAX_VALUE_DEPTH}) | [acc]) AS r"),
        ErrorStage::Runtime,
        "Neo.ClientError.Statement.SemanticError",
        "ValueDepthExceeded: value nesting exceeds 500 levels; container nesting compounds per level (security limit).",
    );
}

#[test]
fn query_size_failure_shape() {
    assert_failure(
        &format!("RETURN 1{}", " ".repeat(QUERY_CAP)),
        ErrorStage::Compile,
        SYNTAX,
        "syntax error: query text of 4194312 bytes exceeds the maximum query size of 4194304 bytes",
    );
}

#[test]
fn nesting_depth_failure_shape() {
    assert_failure(
        &format!("RETURN {}1{}", "(".repeat(600), ")".repeat(600)),
        ErrorStage::Compile,
        SYNTAX,
        "syntax error: parse error: maximum nesting depth of 500 exceeded (line 1, column 508 (offset: 507))",
    );
}
