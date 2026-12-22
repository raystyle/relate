//! The push write path's typed-request wire dialect (ADR-0401 §2): the
//! request `Content-Type` each batch carries is the lowest typed-JSON
//! version that batch's values need — and a server that rejects it
//! answers HTTP 415. The classification scenarios live in `push.rs`;
//! both binaries share the fixtures in `common`.

#![forbid(unsafe_code)]

mod common;

use common::push::{completed, empty_body, entity, movies_db, opts};
use relate_load::{push, PushOutcome, PushScope};
use relate_test_support::loopback::{
    header_values, spawn_scripted_answers, spawn_scripted_responses_capturing_requests,
    ScriptedAnswer,
};

/// The typed request `Content-Type` is the LOWEST typed-JSON dialect that
/// carries the batch's values: a base-type batch travels as v1.0 — so it
/// reaches servers that reject newer versions (Neo4j 2026.04 answers
/// HTTP 415 to v1.2 while accepting v1.0/v1.1) — a VECTOR property raises
/// its batch to v1.1 (2025.11) and a UUID to v1.2 (2026.07). Pre-reads
/// stay plain-JSON parameter bodies.
#[test]
fn write_batches_send_the_lowest_typed_request_version() {
    // Base types: every write batch asks for v1.0.
    let db = movies_db(&[]);
    let (fixture, port) =
        spawn_scripted_responses_capturing_requests("200 OK", vec![empty_body(); 6]);
    completed(push(&opts(port, PushScope::All), &db).unwrap());
    let requests = fixture.join();
    assert_eq!(requests.len(), 6, "{requests:?}");
    // The plan alternates one pre-read then one write per entity (Movie,
    // Person, ACTED_IN): position, not body shape, says which is which.
    for (index, (head, _body)) in requests.iter().enumerate() {
        let expected = if index % 2 == 1 {
            "application/vnd.neo4j.query.v1.0"
        } else {
            "application/json"
        };
        assert_eq!(
            header_values(head, "content-type"),
            [expected],
            "pre-reads stay plain-JSON, write batches pick the value-derived dialect (request {index}): {head:?}"
        );
    }

    // A VECTOR property: that batch needs v1.1 (added in Neo4j 2025.11).
    let db = movies_db(&[
        "MATCH (m:Movie {title: 'Sleepless'}) SET m.embedding = vector([1.0, 2.0], 2, FLOAT64)",
    ]);
    let (fixture, port) =
        spawn_scripted_responses_capturing_requests("200 OK", vec![empty_body(); 2]);
    completed(push(&opts(port, PushScope::Labels(vec!["Movie".into()])), &db).unwrap());
    let requests = fixture.join();
    // One entity: the pre-read lands first, the write second.
    assert_eq!(
        header_values(&requests[0].0, "content-type"),
        ["application/json"],
        "the pre-read stays a plain-JSON parameter body: {:?}",
        requests[0].0
    );
    assert_eq!(
        header_values(&requests[1].0, "content-type"),
        ["application/vnd.neo4j.query.v1.1"],
        "a VECTOR in the batch raises it to v1.1: {:?}",
        requests[1].0
    );

    // A UUID property: that batch needs v1.2 (added in Neo4j 2026.07) —
    // the one dialect 2026.04 rejects.
    let db = movies_db(&[
        "MATCH (m:Movie {title: 'Sleepless'}) SET m.trace = uuid('550e8400-e29b-41d4-a716-446655440000')",
    ]);
    let (fixture, port) =
        spawn_scripted_responses_capturing_requests("200 OK", vec![empty_body(); 2]);
    completed(push(&opts(port, PushScope::Labels(vec!["Movie".into()])), &db).unwrap());
    let requests = fixture.join();
    assert_eq!(
        header_values(&requests[1].0, "content-type"),
        ["application/vnd.neo4j.query.v1.2"],
        "a UUID in the batch raises it to v1.2: {:?}",
        requests[1].0
    );
}

/// A server that rejects the batch's typed dialect (HTTP 415 — what
/// Neo4j 2026.04 answers to a v1.2 request) fails the push loudly and
/// partially: the error keeps the server's reply and names the media
/// type, the values that gated it, and the Neo4j version that added the
/// dialect. Earlier batches that landed stay counted in the report.
#[test]
fn a_415_on_the_typed_request_fails_with_the_dialect_context() {
    let db = movies_db(&[
        "MATCH (m:Movie {title: 'Sleepless'}) SET m.trace = uuid('550e8400-e29b-41d4-a716-446655440000')",
    ]);
    // The Movie pre-read succeeds; its write — a v1.2 batch — 415s the
    // way Neo4j 2026.04 does.
    let (fixture, port) = spawn_scripted_answers(vec![
        ScriptedAnswer::new("200 OK", "application/json", empty_body()),
        ScriptedAnswer::new(
            "415 Unsupported Media Type",
            "application/json",
            "{\"errors\":[{\"code\":\"Neo.ClientError.Request.Invalid\",\"message\":\"Unsupported Media Type\"}]}",
        ),
    ]);
    let outcome = push(&opts(port, PushScope::Labels(vec!["Movie".into()])), &db).unwrap();
    let PushOutcome::Partial { report, error } = outcome else {
        panic!("a rejected write batch must fail the push, not complete");
    };
    let message = error.to_string();
    assert!(
        message.contains("batch 1 of Movie (rows 0..2)"),
        "the failure names the batch: {message}"
    );
    assert!(
        message.contains("HTTP 415") && message.contains("Unsupported Media Type"),
        "the status and the server's reply ride the error: {message}"
    );
    assert!(
        message.contains("application/vnd.neo4j.query.v1.2"),
        "the media type asked for is named: {message}"
    );
    assert!(
        message.contains("UUID values") && message.contains("2026.07"),
        "the values that gated the dialect and its origin are named: {message}"
    );
    // Nothing landed: the report counts the entity as planned, no writes.
    assert_eq!(entity(&report, "Movie").created, 0);
    assert_eq!(report.statements_sent, 0);
    fixture.join().expect("scripted server thread");
}
