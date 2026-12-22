//! Safe mode beside the session's access mode: a statement that writes is
//! refused with the access-mode error on a session that may not write,
//! whether or not safe mode would also refuse its shape, and a refusal that
//! is only safe mode's policy stays a safe-mode refusal. `classify` never
//! runs a statement, so it reports the statement's real query type for a
//! shape safe mode refuses to run.

use crate::common;

use common::fixtures::safe_db;
use common::rows::{assert_rejected, err_text, refused_literal};
use relate::{AccessMode, Database, Error, OpenMode, OpenOptions, QueryType};
use relate_test_support::ce_text;
use std::collections::BTreeMap;

/// A store holding one labelled node, reopened read-only with safe mode on
/// or off. The directory lives as long as the returned guard.
fn read_only_store(safe_mode: bool) -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db").to_str().unwrap().to_string();
    {
        let db = Database::open(&path).unwrap();
        db.connect().unwrap().query("CREATE (:X {a: 1})").unwrap();
        db.checkpoint().unwrap();
    }
    let db = Database::open_with(
        &path,
        OpenOptions {
            mode: OpenMode::ReadOnly,
            safe_mode,
            ..Default::default()
        },
    )
    .unwrap();
    (dir, db)
}

#[test]
fn a_write_on_a_read_only_store_is_an_access_mode_refusal_with_or_without_safe_mode() {
    for safe_mode in [false, true] {
        let (_dir, db) = read_only_store(safe_mode);
        // The first two are label-less new nodes safe mode refuses, the
        // second behind a read; the last is the shape it admits.
        for statement in [
            "CREATE (n)",
            "MATCH (a:X) CREATE (n)",
            "CREATE (n:X)",
            "MATCH (n) DETACH DELETE n",
        ] {
            let mut conn = db.connect().unwrap();
            let error = assert_rejected(
                &mut conn,
                statement,
                &ce_text::write_on_read_only_access_database(),
            );
            assert!(
                matches!(error, Error::Semantic(_)),
                "safe={safe_mode} {statement}: {error:?}"
            );
        }
    }
}

#[test]
fn a_read_shape_safe_mode_refuses_stays_a_safe_mode_refusal_on_a_read_only_store() {
    let (_dir, db) = read_only_store(true);
    let mut conn = db.connect().unwrap();
    let error = assert_rejected(&mut conn, "MATCH (n) RETURN n", "SafeModeViolation");
    assert!(matches!(error, Error::Semantic(_)), "{error:?}");
    // The bounded form reads.
    let rows = conn.query("MATCH (n) RETURN n LIMIT 1").unwrap().rows;
    assert_eq!(rows.len(), 1);
}

#[test]
fn a_label_less_write_on_a_writable_store_is_still_a_safe_mode_refusal() {
    let db = safe_db();
    let mut conn = db.connect().unwrap();
    let error = assert_rejected(&mut conn, "CREATE (n)", "SafeModeViolation");
    assert!(matches!(error, Error::Semantic(_)), "{error:?}");
}

#[test]
fn a_real_syntax_error_on_a_read_only_store_keeps_its_own_error() {
    let (_dir, db) = read_only_store(true);
    let mut conn = db.connect().unwrap();
    let error = refused_literal(&mut conn, "CREATE (n");
    assert!(matches!(error.unlocated(), Error::Syntax(_)), "{error:?}");
    let text = error.to_string();
    assert!(
        !text.contains("WriteOnReadOnlyAccessDatabase") && !text.contains("SafeModeViolation"),
        "{text}"
    );
}

#[test]
fn the_read_access_mode_outranks_safe_mode_for_a_write() {
    let db = safe_db();
    let mut conn = db.connect().unwrap();
    conn.set_access_mode(AccessMode::Read);
    for statement in ["CREATE (n)", "CREATE (n:X)"] {
        assert_rejected(
            &mut conn,
            statement,
            &ce_text::read_access_mode_write("neo4j"),
        );
    }
    // A read shape safe mode refuses is still the policy refusal.
    assert_rejected(&mut conn, "MATCH (n) RETURN n", "SafeModeViolation");
}

#[test]
fn classify_reports_the_query_type_of_a_shape_safe_mode_refuses_to_run() {
    let db = safe_db();
    let mut conn = db.connect().unwrap();

    let write = conn.classify("CREATE (n)", BTreeMap::new()).unwrap();
    assert_eq!(write.header.query_type, QueryType::Write);
    let read = conn
        .classify("MATCH (n) RETURN n", BTreeMap::new())
        .unwrap();
    assert_eq!(read.header.query_type, QueryType::Read);

    // Classification ran nothing, and a run is still refused.
    assert_rejected(&mut conn, "CREATE (n)", "SafeModeViolation");
    let count = conn.query("MATCH (n) RETURN count(n) AS c").unwrap();
    assert_eq!(count.rows[0][0].as_int(), Some(0));

    // A statement that is wrong for another reason still errors, with that
    // reason, not with the policy.
    let text = err_text(conn.classify("CREATE (n", BTreeMap::new()));
    assert!(text.starts_with("syntax error: "), "{text}");
    assert!(!text.contains("SafeModeViolation"), "{text}");
}

#[test]
fn a_whole_store_write_is_refused_and_leaves_the_store_intact() {
    let db = safe_db();
    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Temp {id: 1}), (:Keep {id: 2})")
        .unwrap();
    for statement in ["MATCH (n) DETACH DELETE n", "MATCH (n) SET n.seen = true"] {
        let error = assert_rejected(&mut conn, statement, "SafeModeViolation");
        assert!(
            matches!(error, Error::Semantic(_)),
            "{statement}: {error:?}"
        );
        assert!(error.to_string().contains("whole-store write"), "{error}");
    }
    // Both nodes survive the refused writes (the read is bounded, as safe
    // mode requires).
    let nodes = conn
        .query("MATCH (n) RETURN n.id AS id LIMIT 10")
        .unwrap()
        .rows;
    assert_eq!(nodes.len(), 2);
    // A labelled or filtered write is the routine shape and still runs.
    conn.query("MATCH (n:Temp) DETACH DELETE n").unwrap();
    conn.query("MATCH (n) WHERE n.id = 2 SET n.seen = true")
        .unwrap();
    let rows = conn
        .query("MATCH (n) RETURN n.seen AS s LIMIT 5")
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 1);
}
