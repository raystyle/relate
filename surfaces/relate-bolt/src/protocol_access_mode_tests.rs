//! The Bolt access-mode extra (ADR-0742): `mode: "r"` on a `BEGIN` or an
//! auto-commit `RUN` arms the engine's plan gate, which refuses every
//! statement that would change the graph or the catalog (the
//! write-attempt fact, `plan_mutates_store`) with
//! `Neo.ClientError.Statement.AccessMode` before any work is done — the
//! guarantee official drivers rely on for `execute_read` and READ
//! sessions. The extra's own decode lives in `fields` (the `tx_timeout`
//! malformed-request precedent).

use std::net::TcpStream;

use super::*;
use crate::failures::REQUEST_INVALID_CODE;
use crate::packstream::Pack;
use crate::requests::Message;
use crate::testutil::{
    connected_client, connected_client_with, connected_client_with_db, drain_all, failure_map,
    field, int_column, read_msg, send_begin, send_commit, send_reset, send_run, send_run_with,
    success_map,
};
use relate_error::ACCESS_MODE_CODE;

/// The FAILURE of a refused RUN, as `(code, message)` — the ADR-0742
/// refusal is a pre-execution refusal, so the RUN itself fails (ADR-0319),
/// never the first PULL.
fn run_failure(client: &mut TcpStream) -> (String, String) {
    let metadata = failure_map(read_msg(client));
    (
        field(&metadata, "code").to_string(),
        field(&metadata, "message").to_string(),
    )
}

/// RUN `cypher` (no extra) and drain it: the records' first Int column,
/// and the ending SUCCESS map.
fn run_drained(client: &mut TcpStream, cypher: &str) -> (Vec<i64>, Pack) {
    send_run(client, cypher);
    success_map(read_msg(client));
    let (records, ending) = drain_all(client, Message::Pull);
    (int_column(&records), ending)
}

/// RESET the failed state away — the one way every test here continues
/// past a refused statement (ADR-0110: only RESET answers while failed).
fn reset(client: &mut TcpStream) {
    send_reset(client);
    success_map(read_msg(client));
}

/// A write inside a READ transaction is refused with the AccessMode code
/// at the RUN, and nothing is written (the count probe runs after the
/// RESET that rolls the transaction back).
#[test]
fn a_write_in_a_read_transaction_is_refused_and_writes_nothing() {
    let mut client = connected_client();
    send_begin(&mut client, vec![("mode", Pack::String("r".into()))]);
    success_map(read_msg(&mut client));
    send_run(&mut client, "CREATE (:Probe {k: 1})");
    let (code, message) = run_failure(&mut client);
    assert_eq!(code, ACCESS_MODE_CODE);
    assert!(
        message.contains("Writing in read access mode not allowed. Attempted write to neo4j"),
        "{message}"
    );
    // The failed statement's transaction is rolled back by the RESET that
    // clears the failed state; the mode it carried ends with it.
    reset(&mut client);
    let (counts, _) = run_drained(&mut client, "MATCH (p:Probe) RETURN count(p) AS n");
    assert_eq!(counts, vec![0], "a refused write wrote nothing");
}

/// A read-write statement (`CREATE … RETURN`) is refused the same way —
/// the gate reads the plan type, so a statement that both writes and
/// returns never starts executing.
#[test]
fn a_read_write_statement_is_refused_in_read_mode() {
    let mut client = connected_client();
    send_begin(&mut client, vec![("mode", Pack::String("r".into()))]);
    success_map(read_msg(&mut client));
    send_run(&mut client, "CREATE (p:Probe {k: 1}) RETURN p.k AS n");
    let (code, _) = run_failure(&mut client);
    assert_eq!(code, ACCESS_MODE_CODE);
}

/// A schema statement is refused in READ mode too: only `r` plans run.
#[test]
fn a_schema_statement_is_refused_in_read_mode() {
    let mut client = connected_client();
    send_run_with(
        &mut client,
        "CREATE CONSTRAINT probe_k FOR (n:Probe) REQUIRE n.k IS UNIQUE",
        vec![("mode", Pack::String("r".into()))],
    );
    let (code, _) = run_failure(&mut client);
    assert_eq!(code, ACCESS_MODE_CODE);
}

/// An auto-commit RUN in READ mode — the READ-session spelling — is
/// refused the same way, nothing is written, and the connection's next
/// request resolves its own mode: a following plain RUN is writable
/// again.
#[test]
fn an_auto_commit_write_in_read_mode_is_refused_and_the_next_run_is_writable() {
    let mut client = connected_client();
    send_run_with(
        &mut client,
        "CREATE (:Probe {k: 2})",
        vec![("mode", Pack::String("r".into()))],
    );
    let (code, message) = run_failure(&mut client);
    assert_eq!(code, ACCESS_MODE_CODE);
    assert!(
        message.contains("Writing in read access mode not allowed"),
        "{message}"
    );
    // The refused statement left the session in the failed state
    // (ADR-0110); the RESET that clears it also proves the connection is
    // still alive. The next auto-commit RUN carries no mode and runs
    // writable again.
    reset(&mut client);
    let (_, ending) = run_drained(&mut client, "CREATE (:Probe {k: 3})");
    assert_eq!(
        ending
            .get("stats")
            .and_then(|stats| stats.get("nodes-created")),
        Some(&Pack::Int(1)),
        "the write committed: {ending:?}"
    );
    let (counts, _) = run_drained(&mut client, "MATCH (p:Probe) RETURN count(p) AS n");
    assert_eq!(counts, vec![1], "only the writable RUN's probe exists");
}

/// Reads run in READ mode: the transaction's statements read and end
/// with a clean COMMIT, and the connection is writable again afterwards
/// (the transaction's mode ended with it).
#[test]
fn reads_run_in_read_mode_and_the_connection_is_writable_after_commit() {
    let mut client = connected_client();
    send_begin(&mut client, vec![("mode", Pack::String("r".into()))]);
    success_map(read_msg(&mut client));
    send_run(&mut client, "UNWIND [1, 2] AS a RETURN a");
    success_map(read_msg(&mut client));
    let (records, _) = drain_all(&mut client, Message::Pull);
    assert_eq!(int_column(&records), vec![1, 2]);
    send_commit(&mut client);
    success_map(read_msg(&mut client));
    // The read transaction committed nothing, and the next auto-commit
    // RUN resolves its own mode — no mode, so writable.
    let (_, ending) = run_drained(&mut client, "CREATE (:After {k: 1})");
    assert_eq!(
        ending
            .get("stats")
            .and_then(|stats| stats.get("nodes-created")),
        Some(&Pack::Int(1)),
        "the write after the READ transaction committed: {ending:?}"
    );
}

/// `"w"` is the default: an explicit `mode: "w"` and an absent mode both
/// refuse nothing.
#[test]
fn write_mode_is_the_default_and_refuses_nothing() {
    let mut client = connected_client();
    send_run_with(
        &mut client,
        "CREATE (:W {k: 1})",
        vec![("mode", Pack::String("w".into()))],
    );
    success_map(read_msg(&mut client));
    drain_all(&mut client, Message::Pull);
    let (_, ending) = run_drained(&mut client, "CREATE (:W {k: 2})");
    assert_eq!(
        ending
            .get("stats")
            .and_then(|stats| stats.get("nodes-created")),
        Some(&Pack::Int(1)),
        "an absent mode keeps the writable default: {ending:?}"
    );
    let (counts, _) = run_drained(&mut client, "MATCH (w:W) RETURN count(w) AS n");
    assert_eq!(counts, vec![2]);
}

/// A `mode` that is not the String `"r"` or `"w"` is a malformed request:
/// nothing executes (the `tx_timeout` precedent), and the failure leaves
/// the failed state a RESET clears.
#[test]
fn a_malformed_mode_fails_the_request() {
    let mut client = connected_client();
    for bad in [Pack::String("read".into()), Pack::Int(1), Pack::Bool(true)] {
        send_run_with(&mut client, "RETURN 1 AS n", vec![("mode", bad)]);
        let metadata = failure_map(read_msg(&mut client));
        assert_eq!(field(&metadata, "code"), REQUEST_INVALID_CODE);
        assert!(
            field(&metadata, "message").contains("mode"),
            "{}",
            field(&metadata, "message")
        );
        reset(&mut client);
    }
    // A malformed mode on a BEGIN fails it the same way, and nothing
    // began: the next BEGIN succeeds.
    send_begin(&mut client, vec![("mode", Pack::String("read".into()))]);
    let metadata = failure_map(read_msg(&mut client));
    assert_eq!(field(&metadata, "code"), REQUEST_INVALID_CODE);
    reset(&mut client);
    send_begin(&mut client, vec![]);
    success_map(read_msg(&mut client));
    send_commit(&mut client);
    success_map(read_msg(&mut client));
}

/// A malformed `mode` fails the RUN inside a transaction too — the
/// decode runs wherever the extra rides — while a well-formed one is
/// ignored there: the BEGIN's mode is the transaction's.
#[test]
fn a_run_mode_inside_a_transaction_fails_only_when_malformed() {
    let mut client = connected_client();
    send_begin(&mut client, vec![("mode", Pack::String("r".into()))]);
    success_map(read_msg(&mut client));
    // A well-formed `mode: "w"` on the RUN cannot lift the transaction's
    // READ mode.
    send_run_with(
        &mut client,
        "CREATE (:Probe {k: 1})",
        vec![("mode", Pack::String("w".into()))],
    );
    let (code, _) = run_failure(&mut client);
    assert_eq!(code, ACCESS_MODE_CODE);
    reset(&mut client);
    // A malformed one fails the request wherever it rides.
    send_begin(&mut client, vec![("mode", Pack::String("r".into()))]);
    success_map(read_msg(&mut client));
    send_run_with(&mut client, "RETURN 1 AS n", vec![("mode", Pack::Int(7))]);
    let metadata = failure_map(read_msg(&mut client));
    assert_eq!(field(&metadata, "code"), REQUEST_INVALID_CODE);
    reset(&mut client);
}

/// A read-only `CALL { … }` subquery runs inside a READ transaction and a
/// writing subquery body is refused (the walk descends into it) — the
/// write-attempt key, stated once in the engine's
/// `access_mode_gate_error`.
#[test]
fn subquery_reads_run_and_subquery_writes_are_refused_in_a_read_transaction() {
    let mut client = connected_client();
    send_begin(&mut client, vec![("mode", Pack::String("r".into()))]);
    success_map(read_msg(&mut client));
    send_run(&mut client, "CALL { RETURN 1 AS x } RETURN x");
    success_map(read_msg(&mut client));
    let (records, _) = drain_all(&mut client, Message::Pull);
    assert_eq!(int_column(&records), vec![1]);
    send_commit(&mut client);
    success_map(read_msg(&mut client));
    // A writing body is refused: the full-descent walk sees its CREATE.
    send_begin(&mut client, vec![("mode", Pack::String("r".into()))]);
    success_map(read_msg(&mut client));
    send_run(&mut client, "CALL { CREATE (:Probe {k: 1}) } RETURN 1 AS x");
    let (code, _) = run_failure(&mut client);
    assert_eq!(code, ACCESS_MODE_CODE);
    reset(&mut client);
}

/// Two connections are independent: one connection's READ mode never
/// arms another's gate.
#[test]
fn a_read_mode_does_not_leak_across_connections() {
    let (db, mut reader) = connected_client_with_db();
    send_run_with(
        &mut reader,
        "RETURN 1 AS n",
        vec![("mode", Pack::String("r".into()))],
    );
    success_map(read_msg(&mut reader));
    drain_all(&mut reader, Message::Pull);
    let mut writer = connected_client_with(db, ConnConfig::default());
    send_run(&mut writer, "CREATE (:Other {k: 1})");
    success_map(read_msg(&mut writer));
    drain_all(&mut writer, Message::Pull);
}
