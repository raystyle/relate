//! `Connection::classify`: the access gate's classifier — the plan-derived
//! query type (ADR-0162/ADR-0332), structured plan tree and plan-time
//! notifications (ADR-0363) of the statement **as sent**, with no `EXPLAIN`
//! wrapped around the caller's text. Classifying never executes — a
//! `PROFILE`-prefixed write included — and a syntax error echoes the
//! caller's own statement with the caller's own caret column.

use std::collections::BTreeMap;

use crate::common;

use relate::{QueryType, Value};

use common::fixtures::connection;
use common::plan::{find_node, plan};
use common::rows::scalar_one;

#[test]
fn classify_reports_the_query_type_and_plan_of_the_statement_as_sent() {
    let mut conn = connection();
    for (src, expected) in [
        ("MATCH (n:Person) RETURN n.name", QueryType::Read),
        ("CREATE (p:Person {name: 'A'})", QueryType::Write),
        ("MATCH (n) SET n.x = 1", QueryType::Write),
        ("MATCH (n) SET n.x = 1 RETURN n", QueryType::ReadWrite),
        (
            "CREATE INDEX idx FOR (n:Person) ON (n.name)",
            QueryType::Schema,
        ),
    ] {
        let result = conn.classify(src, BTreeMap::new()).unwrap();
        assert_eq!(result.header.query_type, expected, "{src}");
        // The classification carries no data of its own, like EXPLAIN.
        assert!(result.header.columns.is_empty(), "{src}");
        assert!(result.rows.is_empty(), "{src}");
        assert!(result.plan.is_some(), "{src}");
    }
    // Nothing executed: no nodes, no index.
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n) RETURN count(n) AS c"),
        Value::Int(0)
    );
    // Only the two default lookup indexes every store carries.
    let indexes = conn.query("SHOW INDEXES").unwrap();
    assert_eq!(indexes.rows.len(), 2, "classify created no index");
}

#[test]
fn classify_stamps_the_same_tree_and_notifications_as_the_explain_run() {
    let mut conn = connection();
    conn.query("CREATE (:Person), (:City)").unwrap();
    // One producer, one plan (ADR-0359): the classification's tree is the
    // EXPLAIN run's tree, and its notifications are the plan-time list the
    // MCP envelope carries (ADR-0363 decision 10).
    let classified = conn
        .classify("MATCH (a:Person), (b:City) RETURN a, b", BTreeMap::new())
        .unwrap();
    let explained = conn
        .query("EXPLAIN MATCH (a:Person), (b:City) RETURN a, b")
        .unwrap();
    assert_eq!(
        plan(&classified).to_value(),
        plan(&explained).to_value(),
        "classify's tree is EXPLAIN's tree"
    );
    assert_eq!(
        classified.notifications(),
        explained.notifications(),
        "classify's notifications are EXPLAIN's plan-time list"
    );
    assert!(
        classified
            .notifications()
            .iter()
            .any(|n| n.code() == "Neo.ClientNotification.Statement.CartesianProduct"),
        "the cartesian hint rides the classification: {:?}",
        classified.notifications()
    );
}

#[test]
fn classify_binds_the_calls_params() {
    let mut conn = connection();
    // The bound values ride the admission (LABS-709): a parameter-typed
    // dynamic label validates against them, so a classify that ignored the
    // call's params would never fail here.
    let classified = conn
        .classify(
            "MATCH (n:$($label)) RETURN n",
            BTreeMap::from([("label".to_string(), Value::String("Person".into()))]),
        )
        .unwrap();
    assert_eq!(classified.header.query_type, QueryType::Read);
    let error = conn
        .classify(
            "MATCH (n:$($label)) RETURN n",
            BTreeMap::from([("label".to_string(), Value::Int(1))]),
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("label"),
        "the wrong-typed dynamic label fails at admission: {error}"
    );
}

#[test]
fn classify_never_executes_what_it_plans() {
    let mut conn = connection();
    // The safety invariant the read gate rests on: a planned write leaves
    // the graph untouched — under a bare preamble and under a caller-typed
    // PROFILE alike (PROFILE executes through normal dispatch when run;
    // classification only ever plans).
    for src in ["CREATE (n:Marker)", "PROFILE CREATE (n:Marker)"] {
        let classified = conn.classify(src, BTreeMap::new()).unwrap();
        assert_eq!(classified.header.query_type, QueryType::Write, "{src}");
        assert_eq!(
            scalar_one(&mut conn, "MATCH (n:Marker) RETURN count(n) AS c"),
            Value::Int(0),
            "{src} executed nothing"
        );
    }
    // A caller-typed PROFILE of a read plans as the read it wraps.
    let classified = conn
        .classify("PROFILE MATCH (n) RETURN n", BTreeMap::new())
        .unwrap();
    assert_eq!(classified.header.query_type, QueryType::Read);
    assert!(classified.rows.is_empty(), "classification returns no rows");
    // A caller-typed EXPLAIN plans its inner statement (CYPHER-prefixed
    // included): classify needs no special handling for either.
    for src in [
        "EXPLAIN MATCH (n) RETURN n",
        "CYPHER 25 EXPLAIN MATCH (n) RETURN n",
    ] {
        let classified = conn.classify(src, BTreeMap::new()).unwrap();
        assert_eq!(classified.header.query_type, QueryType::Read, "{src}");
        assert!(
            find_node(plan(&classified), "ProduceResults").is_some(),
            "{src}"
        );
    }
}

#[test]
fn classify_reports_a_syntax_error_against_the_statement_as_sent() {
    let mut conn = connection();
    for src in ["MATCH (n RETURN n", "CYPHER 25 MATCH (n RETURN n"] {
        let classified = conn.classify(src, BTreeMap::new()).unwrap_err();
        let relate::Error::Syntax(text) = classified.unlocated() else {
            panic!("a syntax error classifies as Error::Syntax: {classified}");
        };
        // CLI parity: the exact text a plain run of the same statement
        // reports — the caller's own echo, the caller's own caret column,
        // no wrapped `EXPLAIN` keyword.
        let ran = conn.query(src).unwrap_err();
        assert_eq!(
            classified.to_string(),
            ran.to_string(),
            "{src}: classify's error is the run's error"
        );
        assert!(text.contains(src), "{src} echoed as sent: {text}");
        assert!(!text.contains("EXPLAIN"), "{src}: no wrapped text: {text}");
    }
    // The caret sits under the caller's own column: `RETURN` is column 10
    // of `MATCH (n RETURN n` and column 20 of the CYPHER-prefixed form —
    // not the +8 columns a wrapped `EXPLAIN ` would add.
    let text = conn
        .classify("CYPHER 25 MATCH (n RETURN n", BTreeMap::new())
        .unwrap_err()
        .to_string();
    let caret = text
        .lines()
        .nth(2)
        .unwrap_or_else(|| panic!("the echo carries a caret line: {text}"));
    assert_eq!(caret, &format!("  {}^", " ".repeat(19)), "{text}");
}

/// A data write on a provably empty row stream is a dead write and a
/// `LOAD CSV` only reads its file: both classify `r`, as the reference
/// engine reports them. Every write a row can still reach stays `w`/`rw`.
#[test]
fn classify_reports_dead_writes_and_load_csv_reads_as_reads() {
    let mut conn = connection();
    for (src, expected) in [
        ("MATCH (n) WHERE false CREATE (:Zed)", QueryType::Read),
        ("MATCH (n) WHERE 1 = 2 SET n.a = 1", QueryType::Read),
        ("MATCH (n) FILTER false DELETE n", QueryType::Read),
        (
            "MATCH (n) WITH n WHERE false CREATE (:Zed)",
            QueryType::Read,
        ),
        (
            "LOAD CSV FROM 'file:///x.csv' AS r RETURN r",
            QueryType::Read,
        ),
        ("MATCH (n) WITH n LIMIT 0 CREATE (:Zed)", QueryType::Write),
        ("UNWIND [] AS i CREATE (:Zed)", QueryType::Write),
        ("MATCH (n) WHERE 1 = 2 MERGE (:Zed)", QueryType::Write),
        ("CREATE (:Zed)", QueryType::Write),
        (
            "OPTIONAL MATCH (n) WHERE false CREATE (:Zed)",
            QueryType::Write,
        ),
        (
            "LOAD CSV FROM 'file:///x.csv' AS r CREATE (:Zed {x: r[0]})",
            QueryType::Write,
        ),
        (
            "LOAD CSV FROM 'file:///x.csv' AS r CREATE (:Zed) RETURN r",
            QueryType::ReadWrite,
        ),
    ] {
        let result = conn.classify(src, BTreeMap::new()).unwrap();
        assert_eq!(result.header.query_type, expected, "{src}");
    }
}

/// The classification never weakens enforcement: the dead write still
/// runs (writing nothing) on a writable connection, and READ mode still
/// refuses it — access mode keys on the write attempt, not the type.
#[test]
fn a_dead_write_runs_and_changes_nothing_and_read_mode_still_refuses_it() {
    use relate::AccessMode;
    let mut conn = connection();
    conn.query("CREATE (:Keep)").unwrap();
    let result = conn.query("MATCH (n) WHERE false CREATE (:Zed)").unwrap();
    assert_eq!(result.header.query_type, QueryType::Read);
    assert_eq!(
        scalar_one(&mut conn, "MATCH (n:Zed) RETURN count(n) AS c"),
        Value::Int(0)
    );
    conn.set_access_mode(AccessMode::Read);
    let err = conn
        .query("MATCH (n) WHERE false CREATE (:Zed)")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Writing in read access mode not allowed"),
        "{err}"
    );
    conn.set_access_mode(AccessMode::Write);
}

/// A constant-false predicate spelled with integer literals is
/// auto-parameterized by the plan cache. The type must not depend on
/// whether the plan was compiled or served from the cache, nor on the
/// literals' values.
#[test]
fn a_dead_write_keeps_its_type_across_plan_cache_hits_and_other_literals() {
    let mut conn = connection();
    for run in 0..3 {
        let result = conn.query("MATCH (n) WHERE 1 = 2 CREATE (:Zed)").unwrap();
        assert_eq!(result.header.query_type, QueryType::Read, "query run {run}");
        let result = conn
            .classify("MATCH (n) WHERE 1 = 2 CREATE (:Zed)", BTreeMap::new())
            .unwrap();
        assert_eq!(result.header.query_type, QueryType::Read, "classify {run}");
    }
    for src in [
        "MATCH (n) WHERE 1 + 1 = 3 SET n.a = 1",
        "MATCH (n) WHERE 5 < 3 AND n.k = 7 DELETE n",
        "MATCH (n) WHERE NOT (4 >= 3) CREATE (:Zed)",
    ] {
        for run in 0..2 {
            let result = conn.query(src).unwrap();
            assert_eq!(result.header.query_type, QueryType::Read, "{src} run {run}");
        }
    }
    // Same shape, literals that make the predicate true: never dead.
    let result = conn.query("MATCH (n) WHERE 2 = 2 CREATE (:Zed)").unwrap();
    assert_eq!(result.header.query_type, QueryType::Write);
    let result = conn.query("MATCH (n) WHERE 1 = 2 CREATE (:Zed)").unwrap();
    assert_eq!(result.header.query_type, QueryType::Read);
}

/// The type is the statement's own literals' answer, never its template's:
/// two statements of one template (`MATCH (n) WHERE <int> = <int> CREATE …`)
/// run on one connection in both orders, and the type follows each run's
/// literals. A dead write is write-routed, so the plan cache never keeps
/// its plan and every run compiles; the cache outcome is asserted, so a
/// future admission change that caches writes shows up here (the cached
/// path re-derives the type per run, pinned by the gate's unit test).
#[test]
fn one_template_types_each_run_by_its_own_literals() {
    use relate::PlanCacheOutcome;
    let dead = "MATCH (n) WHERE 1 = 2 CREATE (:Zed)";
    let live = "MATCH (n) WHERE 1 = 1 CREATE (:Zed)";
    let (dead, live) = ((dead, QueryType::Read), (live, QueryType::Write));
    for order in [[dead, live], [live, dead]] {
        let mut conn = connection();
        for run in 0..2 {
            for (src, want) in order {
                let result = conn.query(src).unwrap();
                assert_eq!(result.header.query_type, want, "{src} run {run}");
                assert!(
                    matches!(
                        result.plan_cache(),
                        PlanCacheOutcome::Miss | PlanCacheOutcome::Bypassed
                    ),
                    "{src} run {run}: a write-routed plan is never cached, got {:?}",
                    result.plan_cache()
                );
                let classified = conn.classify(src, BTreeMap::new()).unwrap();
                assert_eq!(classified.header.query_type, want, "classify {src} {run}");
            }
        }
    }
}
