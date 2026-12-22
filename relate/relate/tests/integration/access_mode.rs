//! The READ access mode (ADR-0742): `Connection::set_access_mode` arms
//! the plan gate, which refuses — before any work is done, with the
//! AccessMode error — every statement that would change the graph or the
//! catalog (the write-attempt fact, `plan_mutates_store`, stated once in
//! the engine's `access_mode_gate_error`; a read-only `CALL { … }`
//! admits), while reads and the writable default are untouched.

use crate::common;

use common::fixtures::connection;
use common::rows::err_text;
use relate::{AccessMode, Connection};

/// The refused-run read's text-asserting core: runs `statement` under
/// READ mode, asserts the AccessMode refusal and returns its text — the
/// one spelling of every refusal assert in this file, so no refusal
/// passes on an unrelated error.
fn refused_in_read_mode(conn: &mut Connection, statement: &str) -> String {
    conn.set_access_mode(AccessMode::Read);
    let err = err_text(conn.query(statement));
    assert!(
        err.contains("Writing in read access mode not allowed. Attempted write to neo4j"),
        "{statement}: {err}"
    );
    err
}

/// [`refused_in_read_mode`] plus the writable restore — the standalone
/// refusal-list reads, which step the mode explicitly.
fn refused_text(conn: &mut Connection, statement: &str) -> String {
    let err = refused_in_read_mode(conn, statement);
    conn.set_access_mode(AccessMode::Write);
    err
}

/// Every statement class that changes the graph or the catalog is
/// refused with the AccessMode text naming the routed database — data
/// writes, read-writes, schema commands, writing subquery bodies and
/// writes-flagged built-in calls — while a read runs unchanged.
#[test]
fn a_read_mode_refuses_every_writing_statement_class() {
    let mut conn = connection();
    for statement in [
        // a write: no returned columns
        "CREATE (:Probe {k: 1})",
        // a read-write: a write with returned columns
        "CREATE (p:Probe {k: 1}) RETURN p.k AS n",
        // a schema command
        "CREATE CONSTRAINT probe_k FOR (n:Probe) REQUIRE n.k IS UNIQUE",
        // a data update
        "MATCH (n:NoMatch) SET n.k = 1",
        // a writing `CALL { … }` body — the walk descends into it
        "CALL { CREATE (:Probe {k: 1}) } RETURN 1 AS n",
        "CALL { MATCH (n:NoMatch) SET n.k = 1 } RETURN 1 AS n",
        // a compat writer (ADR-0699): the front end rewrites it into the
        // `SET` it stands for and eliminates the CALL, so the refusal is
        // the write clause it became. The node argument is the shim's
        // declared NODE param spelled as one node — a list argument
        // (`[n]`, the real apoc signature) binds the body's `SET` target
        // to a statically-known list, which the plan-time non-node label
        // gate rejects (REL8-2781) before the access gate ever sees a
        // plan.
        "MATCH (n:NoMatch) CALL apoc.create.addLabels(n, ['X']) YIELD node RETURN node",
        // a direct writes-flagged built-in call — the effect question:
        // this arm alone guards the calls the rewrite never produces
        // (the ontology family writes this way)
        "CALL db.createLabel('Probe')",
        // TERMINATE TRANSACTIONS (ADR-0742)
        "TERMINATE TRANSACTIONS 'neo4j-transaction-1'",
        // EXPLAIN-wrapped: the gate is plan-based, like its siblings
        "EXPLAIN CREATE (:Probe {k: 1})",
    ] {
        refused_text(&mut conn, statement);
    }
    // A read runs under the mode, including the shapes the conservative
    // query-type classifier counts as writes: a read-only `CALL { … }`
    // body and the wrapped statement's classification stay metadata.
    let explained = "EXPLAIN CREATE (p:Probe {k: 1}) RETURN p.k AS n";
    refused_in_read_mode(&mut conn, explained);
    conn.set_access_mode(AccessMode::Read);
    for statement in [
        "RETURN 1 AS n",
        "CALL { RETURN 1 AS x } RETURN x",
        "CALL { MATCH (n:NoMatch) RETURN n } RETURN n",
        "CALL db.labels()",
    ] {
        conn.query(statement)
            .unwrap_or_else(|e| panic!("{statement}: a read must run under READ mode: {e}"));
    }
    conn.set_access_mode(AccessMode::Write);
}

/// A store-registered procedure is a static row table, not a write: its
/// call runs under READ mode (the effect question, not the namespace
/// gate's could-write question).
#[test]
fn a_registered_procedure_call_runs_in_read_mode() {
    let db = common::fixtures::database();
    db.register_procedure(relate::Procedure {
        name: "custom.ping".to_string(),
        arg_names: vec![],
        arg_types: vec![],
        yield_names: vec!["ok".to_string()],
        rows: vec![std::collections::BTreeMap::from([(
            "ok".to_string(),
            relate::Value::Bool(true),
        )])],
    })
    .unwrap();
    let mut conn = db.connect().unwrap();
    conn.set_access_mode(AccessMode::Read);
    let result = conn.query("CALL custom.ping() YIELD ok RETURN ok").unwrap();
    assert_eq!(result.rows.len(), 1);
}

/// The refusal is classified through the engine's one error table: the
/// Neo4j code drivers branch on, Neo4j's access-rule GQLSTATUS, never
/// retryable.
#[test]
fn the_access_mode_refusal_is_classified_with_neo4js_codes() {
    let mut conn = connection();
    conn.set_access_mode(AccessMode::Read);
    let err = conn.query("CREATE (:Probe {k: 1})").unwrap_err();
    let info = relate_error::error_info(&err);
    assert_eq!(info.neo4j_code, relate_error::ACCESS_MODE_CODE);
    assert_eq!(info.neo4j_code, "Neo.ClientError.Statement.AccessMode");
    assert_eq!(info.gql_status, "42N02");
    assert!(!info.retryable);
    conn.set_access_mode(AccessMode::Write);
}

/// A refused statement writes nothing: the count probe after the refusal
/// reads zero (under the same READ mode — the probe is itself a read).
#[test]
fn a_refused_write_writes_nothing() {
    let mut conn = connection();
    refused_in_read_mode(&mut conn, "CREATE (:Probe {k: 1})");
    let result = conn.query("MATCH (p:Probe) RETURN count(p) AS n").unwrap();
    assert_eq!(result.rows[0][0], relate::Value::Int(0));
}

/// The mode covers every statement of an open transaction — a read among
/// them runs — and the refusal, like any failed statement, poisons the
/// transaction for a rollback; the writable default stands after the
/// transaction ended.
#[test]
fn a_read_mode_covers_every_statement_of_a_transaction() {
    let mut conn = connection();
    conn.begin().unwrap();
    conn.set_access_mode(AccessMode::Read);
    // A read runs under the mode inside the transaction.
    let result = conn.query("RETURN 1 AS n").unwrap();
    assert_eq!(result.rows.len(), 1);
    // The refusal — asserted as the AccessMode message — like any failed
    // statement ends the transaction's usable life; the rollback
    // releases it.
    refused_in_read_mode(&mut conn, "CREATE (:Probe {k: 1})");
    assert!(conn.query("RETURN 1 AS n").is_err());
    conn.rollback().unwrap();
    // The mode is the caller's per-request fact, not the transaction's:
    // re-resolving it the way a surface does (a fresh request with no
    // mode) arms the writable default again.
    conn.set_access_mode(AccessMode::Write);
    conn.query("CREATE (:Probe {k: 2})").unwrap();
    let result = conn.query("MATCH (p:Probe) RETURN count(p) AS n").unwrap();
    assert_eq!(result.rows[0][0], relate::Value::Int(1));
}

/// The mode is per request, the way a statement budget is: re-arming the
/// writable default between statements is the surface's own resolution,
/// and it holds across auto-commit and explicit transactions alike.
#[test]
fn the_mode_is_re_resolved_per_request() {
    let mut conn = connection();
    // Read, then writable again, in two consecutive auto-commit requests.
    refused_in_read_mode(&mut conn, "CREATE (:A {k: 1})");
    conn.set_access_mode(AccessMode::Write);
    conn.query("CREATE (:A {k: 1})").unwrap();
    // And back to read — the count probe runs under it, a read.
    refused_in_read_mode(&mut conn, "CREATE (:A {k: 2})");
    let result = conn.query("MATCH (a:A) RETURN count(a) AS n").unwrap();
    assert_eq!(result.rows[0][0], relate::Value::Int(1));
}

// --- ADR-0887: the scoped arm and the read-only transaction ------------

const ACCESS_MODE_REFUSAL: &str =
    "Writing in read access mode not allowed. Attempted write to neo4j";

/// The scoped arm refuses a write inside its scope with the AccessMode
/// error and puts the previous (writable) mode back afterwards.
#[test]
fn the_scoped_arm_refuses_a_write_and_restores_the_mode() {
    let mut conn = connection();
    let err = conn.with_read_only(|c| err_text(c.query("CREATE (:Probe {k: 1})")));
    assert!(err.contains(ACCESS_MODE_REFUSAL), "{err}");
    assert_eq!(conn.access_mode(), AccessMode::Write);
    conn.query("CREATE (:Probe {k: 2})").unwrap();
    let n = conn.query("MATCH (p:Probe) RETURN count(p) AS n").unwrap();
    assert_eq!(n.rows[0][0], relate::Value::Int(1));
}

/// The scoped arm runs the statement classes ADR-0742's gate admits and
/// refuses the ones it refuses: the arm is the same gate, not a second list.
#[test]
fn the_scoped_arm_is_the_plan_gate() {
    let mut conn = connection();
    conn.with_read_only(|c| {
        for read in [
            "RETURN 1 AS n",
            "CALL { RETURN 1 AS n } RETURN n",
            "EXPLAIN RETURN 1 AS n",
            "SHOW SETTINGS YIELD name RETURN count(name) AS n",
        ] {
            c.query(read).unwrap_or_else(|e| panic!("{read}: {e}"));
        }
        for write in [
            "CREATE (:Probe)",
            "EXPLAIN CREATE (:Probe)",
            "CALL { CREATE (:Probe) } RETURN 1 AS n",
            "CREATE CONSTRAINT probe_k FOR (n:Probe) REQUIRE n.k IS UNIQUE",
            "CALL db.createLabel('Probe')",
            "CALL db.checkpoint()",
        ] {
            let err = err_text(c.query(write));
            assert!(err.contains(ACCESS_MODE_REFUSAL), "{write}: {err}");
        }
    });
}

/// The scoped arm narrows and never widens: inside a connection already
/// armed read it changes nothing, and the connection is still read after.
#[test]
fn the_scoped_arm_never_widens_a_read_connection() {
    let mut conn = connection();
    conn.set_access_mode(AccessMode::Read);
    conn.with_read_only(|c| {
        assert!(err_text(c.query("CREATE (:Probe)")).contains(ACCESS_MODE_REFUSAL));
    });
    assert_eq!(conn.access_mode(), AccessMode::Read);
    assert!(err_text(conn.query("CREATE (:Probe)")).contains(ACCESS_MODE_REFUSAL));
}

/// A read-only transaction holds from `begin_read_only` to its end: a read
/// runs, a write is refused with the AccessMode error (failing the
/// transaction like any statement error), and after the rollback the
/// connection writes again.
#[test]
fn a_read_only_transaction_refuses_writes_until_it_ends() {
    let mut conn = connection();
    conn.begin_read_only().unwrap();
    assert_eq!(conn.query("RETURN 1 AS n").unwrap().rows.len(), 1);
    let err = err_text(conn.query("CREATE (:Probe {k: 1})"));
    assert!(err.contains(ACCESS_MODE_REFUSAL), "{err}");
    conn.rollback().unwrap();
    assert_eq!(conn.access_mode(), AccessMode::Write);
    conn.query("CREATE (:Probe {k: 2})").unwrap();
}

/// The mode ends with the transaction by commit as well, and a read-only
/// transaction commits cleanly.
#[test]
fn a_read_only_transaction_commits_and_the_mode_ends() {
    let mut conn = connection();
    conn.begin_read_only().unwrap();
    conn.query("RETURN 1 AS n").unwrap();
    conn.commit().unwrap();
    conn.query("CREATE (:Probe {k: 1})").unwrap();
}

/// A transaction on a connection already armed read stays read when it
/// ends: arming a transaction never widens, and its end never widens.
#[test]
fn a_read_only_transaction_on_a_read_connection_stays_read() {
    let mut conn = connection();
    conn.set_access_mode(AccessMode::Read);
    conn.begin_read_only().unwrap();
    conn.commit().unwrap();
    assert!(err_text(conn.query("CREATE (:Probe)")).contains(ACCESS_MODE_REFUSAL));
}

/// A plain `begin` is unchanged: writes run inside it.
#[test]
fn a_plain_transaction_still_writes() {
    let mut conn = connection();
    conn.begin().unwrap();
    conn.query("CREATE (:Probe {k: 1})").unwrap();
    conn.commit().unwrap();
}
