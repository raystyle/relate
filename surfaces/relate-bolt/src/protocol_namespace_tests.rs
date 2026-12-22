//! Namespace / db-routing protocol tests (ADR-0117 §7): the RUN/BEGIN `db`
//! extra, absent/null/empty `db` fallbacks, no carry-over between requests,
//! BEGIN-time transaction namespace inheritance, `db` no-ops while a
//! transaction is open, unknown-db FAILUREs (a hidden namespace's name
//! included, ADR-0830), non-canonical casing, USE-target echo, and DISCARD
//! `db`.
use crate::failures::REQUEST_INVALID_CODE;
use crate::packstream::Pack;
use crate::requests::Message;
use crate::testutil::{
    assert_closes, drain_all, failure_map, field, pull_ending, read_msg, send_begin, send_commit,
    send_reset, send_rollback, send_run_legacy, send_run_with, success_map,
};
use std::net::TcpStream;

/// The [`run_and_pull`] yields: the full RECORDs, then the PULL SUCCESS map.
type RunAndPull = (Vec<Vec<Pack>>, Pack);

/// The wire form of the RUN [`run_and_pull`] sends.
enum RunShape<'a> {
    /// The two-field form with no extra map ([`send_run_legacy`]).
    TwoField,
    /// The three-field form carrying these extra entries ([`send_run_with`]).
    ThreeField(Vec<(&'a str, Pack)>),
}

/// Send RUN `cypher` at 4.4 in the `shape` wire form, asserting its SUCCESS.
fn run(client: &mut TcpStream, cypher: &str, shape: RunShape) {
    match shape {
        RunShape::ThreeField(entries) => send_run_with(client, cypher, entries),
        RunShape::TwoField => send_run_legacy(client, cypher),
    }
    success_map(read_msg(client));
}

/// RUN `cypher` in the `shape` wire form, then PULL -1; return the full
/// RECORDs and the final PULL SUCCESS.
fn run_and_pull(client: &mut TcpStream, cypher: &str, shape: RunShape) -> RunAndPull {
    run(client, cypher, shape);
    drain_all(client, Message::Pull)
}

/// RUN `cypher` in the `shape` wire form, then DISCARD the pending result;
/// return the DISCARD SUCCESS.
fn run_and_discard(client: &mut TcpStream, cypher: &str, shape: RunShape) -> Pack {
    run(client, cypher, shape);
    pull_ending(client, Message::Discard, vec![]).1
}

/// Assert `fields` is the unknown-database FAILURE with the CE text for
/// `name`.
fn assert_unknown_db_failure(fields: &Pack, name: &str) {
    assert_eq!(
        field(fields, "code"),
        "Neo.ClientError.Database.DatabaseNotFound"
    );
    assert!(
        field(fields, "message").ends_with(&format!("Graph not found: {name}")),
        "FAILURE message must end with the CE text: {}",
        field(fields, "message")
    );
}

/// The `db` of a PULL/DISCARD SUCCESS map (ADR-0117 §7).
fn success_db(m: &Pack) -> &str {
    field(m, "db")
}

fn db_extra(db: Pack) -> Vec<(&'static str, Pack)> {
    vec![("db", db)]
}

/// One fresh server plus one handshook client — the fixture every namespace
/// test in this file starts from.
#[test]
fn run_extra_db_selects_the_namespace_for_that_request() {
    let mut client = crate::testutil::connected_client();

    let (records, pull) = run_and_pull(
        &mut client,
        "SHOW DATABASES",
        RunShape::ThreeField(db_extra(Pack::String("system".into()))),
    );
    // `system` answers administration commands, not graph queries; the
    // listing is the two listed namespaces (ADR-0830).
    assert_eq!(records.len(), 2);
    assert_eq!(success_db(&pull), "system");

    // No carry-over: the next RUN without `db` is back in `neo4j`.
    let (_, pull) = run_and_pull(&mut client, "MATCH (n) RETURN count(n)", RunShape::TwoField);
    assert_eq!(success_db(&pull), "neo4j");
}

#[test]
fn run_extra_db_absent_null_or_empty_means_neo4j() {
    let mut client = crate::testutil::connected_client();

    let shapes = [
        // No extra map at all.
        RunShape::TwoField,
        // Extra map without a `db` key.
        RunShape::ThreeField(vec![]),
        // `db: null`.
        RunShape::ThreeField(db_extra(Pack::Null)),
        // `db: ""`.
        RunShape::ThreeField(db_extra(Pack::String(String::new()))),
    ];
    for shape in shapes {
        let (_, pull) = run_and_pull(&mut client, "RETURN 1 AS n", shape);
        assert_eq!(success_db(&pull), "neo4j");
    }
}

#[test]
fn begin_extra_db_selects_the_transaction_namespace() {
    let mut client = crate::testutil::connected_client();

    send_begin(&mut client, db_extra(Pack::String("system".into())));
    success_map(read_msg(&mut client));

    // A RUN inside the transaction carries no `db` and runs in the
    // BEGIN-time namespace.
    let (records, pull) = run_and_pull(&mut client, "SHOW DATABASES", RunShape::TwoField);
    assert_eq!(records.len(), 2);
    assert_eq!(success_db(&pull), "system");

    send_commit(&mut client);
    success_map(read_msg(&mut client));

    // After COMMIT an auto-commit RUN without `db` is back in `neo4j`.
    let (_, pull) = run_and_pull(&mut client, "MATCH (n) RETURN count(n)", RunShape::TwoField);
    assert_eq!(success_db(&pull), "neo4j");
}

#[test]
fn unknown_db_on_run_or_begin_fails_with_the_ce_text() {
    // ADR-0830: a hidden namespace is unknown to the `db` extra exactly
    // like a name that never existed — the same FAILURE, under the
    // fixture's `ontology` opt-in too (the opt-in never makes it visible).
    let mut client = crate::testutil::connected_client();
    for name in ["nosuch", "system_ontologies", "SYSTEM_ONTOLOGIES"] {
        // Unknown db on an auto-commit RUN.
        send_run_with(
            &mut client,
            "RETURN 1 AS n",
            db_extra(Pack::String(name.into())),
        );
        assert_unknown_db_failure(&failure_map(read_msg(&mut client)), name);

        // RESET clears the failed state; an unknown db on BEGIN fails the same.
        send_reset(&mut client);
        success_map(read_msg(&mut client));
        send_begin(&mut client, db_extra(Pack::String(name.into())));
        assert_unknown_db_failure(&failure_map(read_msg(&mut client)), name);

        // RESET, then the session is usable again in `neo4j`.
        send_reset(&mut client);
        success_map(read_msg(&mut client));
        let (_, pull) = run_and_pull(&mut client, "RETURN 1 AS n", RunShape::TwoField);
        assert_eq!(success_db(&pull), "neo4j");
    }
}

#[test]
fn the_hidden_db_is_never_listed() {
    let mut client = crate::testutil::connected_client();
    // Nothing lists it: SHOW DATABASES from `system` is the two listed rows.
    let (records, _) = run_and_pull(
        &mut client,
        "SHOW DATABASES YIELD name RETURN name",
        RunShape::ThreeField(db_extra(Pack::String("system".into()))),
    );
    assert_eq!(
        records,
        vec![
            vec![Pack::String("neo4j".into())],
            vec![Pack::String("system".into())]
        ]
    );
}

#[test]
fn non_canonical_db_casing_echoes_the_canonical_namespace() {
    let mut client = crate::testutil::connected_client();

    // The driver sends non-canonical casing; the engine canonicalizes.
    let discard = run_and_discard(
        &mut client,
        "SHOW DATABASES",
        RunShape::ThreeField(db_extra(Pack::String("SYSTEM".into()))),
    );
    // DISCARD with a pending result reports the engine's canonical namespace.
    assert_eq!(success_db(&discard), "system");

    // The ending PULL SUCCESS is canonical too — not the raw driver string.
    // (A DISCARD with no open result is a protocol breach, ADR-0314.)
    let (_, pull) = run_and_pull(
        &mut client,
        "SHOW DATABASES",
        RunShape::ThreeField(db_extra(Pack::String("SYSTEM".into()))),
    );
    assert_eq!(success_db(&pull), "system");
}

#[test]
fn use_target_query_echoes_the_namespace_the_query_ran_in() {
    // Regression (ADR-0117 §7): PULL/DISCARD SUCCESS must echo the
    // namespace the query RAN in — the statement's resolved USE target —
    // not the live session namespace.
    let mut client = crate::testutil::connected_client();

    // No db extra: the session namespace is `neo4j`, but the statement
    // runs in `system` via USE.
    let (records, pull) = run_and_pull(
        &mut client,
        "USE system CALL db.info() YIELD name RETURN name",
        RunShape::TwoField,
    );
    assert_eq!(records, vec![vec![Pack::String("system".into())]]);
    assert_eq!(success_db(&pull), "system");

    // DISCARD with a pending result also echoes the USE target, not the
    // session namespace.
    let discard = run_and_discard(
        &mut client,
        "USE system CALL db.info() YIELD name RETURN name",
        RunShape::TwoField,
    );
    assert_eq!(success_db(&discard), "system");

    // A statement without USE echoes the session namespace on DISCARD.
    let discard = run_and_discard(&mut client, "RETURN 1 AS n", RunShape::TwoField);
    assert_eq!(success_db(&discard), "neo4j");
}

#[test]
fn discard_success_carries_db() {
    let mut client = crate::testutil::connected_client();

    let discard = run_and_discard(
        &mut client,
        "SHOW DATABASES",
        RunShape::ThreeField(db_extra(Pack::String("system".into()))),
    );
    assert_eq!(success_db(&discard), "system");
}

#[test]
fn run_extra_db_inside_a_transaction_is_ignored() {
    let mut client = crate::testutil::connected_client();

    send_begin(&mut client, db_extra(Pack::String("system".into())));
    success_map(read_msg(&mut client));

    // A RUN inside the transaction keeps the BEGIN-time namespace even when
    // it carries a `db` (ADR-0117 §7): the namespace cannot change while a
    // transaction is open, so the extra is ignored rather than applied.
    // (The probe is an administration command: `system` answers those, not
    // graph queries — ADR-0116.)
    let (records, pull) = run_and_pull(
        &mut client,
        "SHOW DATABASES",
        RunShape::ThreeField(db_extra(Pack::String("neo4j".into()))),
    );
    assert_eq!(records.len(), 2);
    assert_eq!(success_db(&pull), "system");

    send_rollback(&mut client);
    success_map(read_msg(&mut client));
}

#[test]
fn nested_begin_is_a_breach_before_its_extra_db_is_applied() {
    let mut client = crate::testutil::connected_client();

    send_begin(&mut client, db_extra(Pack::String("system".into())));
    success_map(read_msg(&mut client));

    // A nested BEGIN is a protocol breach (ADR-0314), detected from the
    // session state before its extra's `db` or the engine is touched: one
    // FAILURE, then the server closes the connection.
    send_begin(&mut client, db_extra(Pack::String("neo4j".into())));
    let fields = failure_map(read_msg(&mut client));
    assert_eq!(field(&fields, "code"), REQUEST_INVALID_CODE);
    assert_eq!(
        field(&fields, "message"),
        "Message of type BeginMessage cannot be handled by a session in the IN_TRANSACTION state."
    );
    assert_closes(&mut client, "a nested BEGIN closes the connection");
}
