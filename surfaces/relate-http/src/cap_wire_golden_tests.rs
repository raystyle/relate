//! Golden HTTP error envelope of the four cap refusals the engine raises
//! as bare text payloads (value depth, traversal depth, query size,
//! nesting depth): the status, the envelope's error code and the message a
//! client sees. The shape is the public error contract; an internal change
//! to how the refusals are classified must leave it byte-identical.

use relate::{Database, MAX_TRAVERSAL_DEPTH, MAX_VALUE_DEPTH};
use relate_auth::AuthConfig;
use relate_test_support::loopback::{exchange, post};

use crate::server::tests::start;
use crate::HttpConfig;

/// The documented query-text cap (ADR-0257, `docs/api/http/spec.md`): 4 MiB.
/// The crate does not link the parser that owns the constant.
const MAX_QUERY_BYTES: usize = 4 * 1024 * 1024;

const QUERY_PATH: &str = "/db/neo4j/query/v2";

/// The (status, first error code, first error message) of one statement.
fn refusal_of(statement: &str) -> (u16, String, String) {
    let port = start(
        Database::open(":memory:").unwrap(),
        HttpConfig::new(AuthConfig::None),
    );
    let body = serde_json::json!({ "statement": statement }).to_string();
    let (status, reply) = exchange(port, post(QUERY_PATH, &body, None).as_bytes());
    let json: serde_json::Value = serde_json::from_str(&reply).expect("a JSON error envelope");
    let error = &json["errors"][0];
    (
        status,
        error["code"].as_str().expect("a code").to_owned(),
        error["message"].as_str().expect("a message").to_owned(),
    )
}

fn assert_refusal(statement: &str, status: u16, code: &str, message_head: &str) {
    let (got_status, got_code, message) = refusal_of(statement);
    assert_eq!(got_status, status);
    assert_eq!(got_code, code);
    assert_eq!(message.lines().next().unwrap(), message_head);
}

#[test]
fn traversal_depth_envelope_shape() {
    assert_refusal(
        &format!(
            "MATCH (a)-[*1..{}]->(b) RETURN count(*) AS n",
            u64::from(MAX_TRAVERSAL_DEPTH) + 1
        ),
        400,
        "42N06",
        "syntax error: TraversalDepthExceeded: This query allows paths up to 501 hops. This is a safety limit protecting against excessive traversal (not a database limit) — lower the path bound, or raise the traversal-depth limit (up to 10000).",
    );
}

#[test]
fn value_depth_envelope_shape() {
    assert_refusal(
        &format!("RETURN reduce(acc = [], x IN range(1, {MAX_VALUE_DEPTH}) | [acc]) AS r"),
        400,
        "42000",
        "ValueDepthExceeded: value nesting exceeds 500 levels; container nesting compounds per level (security limit).",
    );
}

#[test]
fn query_size_envelope_shape() {
    assert_refusal(
        &format!("RETURN 1{}", " ".repeat(MAX_QUERY_BYTES)),
        400,
        "42N06",
        "syntax error: query text of 4194312 bytes exceeds the maximum query size of 4194304 bytes",
    );
}

#[test]
fn nesting_depth_envelope_shape() {
    assert_refusal(
        &format!("RETURN {}1{}", "(".repeat(600), ")".repeat(600)),
        400,
        "42N06",
        "syntax error: parse error: maximum nesting depth of 500 exceeded (line 1, column 508 (offset: 507))",
    );
}
