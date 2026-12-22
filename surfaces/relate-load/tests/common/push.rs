//! The push scenarios' shared fixtures (ADR-0401): the movies-shaped
//! store, the loopback `PushOpts`, and the report/body helpers every push
//! test binary — `push.rs` (the classification scenarios) and
//! `push_wire.rs` (the typed-request wire dialect) — consults, so the two
//! binaries share one fixture, never two copies.

// Each test binary compiles the common modules and uses one family, so a
// helper dead in one binary is not dead in the crate.
#![allow(dead_code)]

use relate::Database;
use relate_load::{
    PolicySpec, PushOpts, PushOutcome, PushScope, RelMode, UnkeyedAction, DEFAULT_BATCH_SIZE,
};
use serde_json::{json, Value as Json};

/// The movies-shaped store the scenarios push: Person keyed by `name`,
/// Movie keyed by `title`, one ACTED_IN rel per (person, movie).
pub(crate) fn movies_db(extra: &[&str]) -> Database {
    let db = Database::open(":memory:").unwrap();
    let mut conn = db.connect().unwrap();
    let mut statements = vec![
        "CREATE CONSTRAINT m_title IF NOT EXISTS FOR (m:Movie) REQUIRE m.title IS UNIQUE",
        "CREATE CONSTRAINT p_name IF NOT EXISTS FOR (p:Person) REQUIRE p.name IS UNIQUE",
        "CREATE (:Person {name: 'Tom', age: 61})",
        "CREATE (:Person {name: 'Meg', age: 54})",
        "CREATE (:Movie {title: 'Sleepless', released: 1993})",
        "CREATE (:Movie {title: 'Youve', released: 1998})",
        "MATCH (p:Person {name: 'Tom'}), (m:Movie {title: 'Sleepless'}) CREATE (p)-[:ACTED_IN {roles: ['Sam']}]->(m)",
        "MATCH (p:Person {name: 'Meg'}), (m:Movie {title: 'Youve'}) CREATE (p)-[:ACTED_IN {roles: ['Annie']}]->(m)",
    ];
    statements.extend(extra.iter().copied());
    for statement in statements {
        conn.query(statement).unwrap();
    }
    db
}

/// The loopback `PushOpts` for one port and scope.
pub(crate) fn opts(port: u16, scope: PushScope) -> PushOpts {
    PushOpts {
        credentials: relate_load::Credentials {
            uri: format!("http://127.0.0.1:{port}"),
            username: "neo4j".into(),
            password: "pw".into(),
            database: "neo4j".into(),
        },
        scope,
        batch_size: DEFAULT_BATCH_SIZE,
        nodes_update: PolicySpec::default_spec(),
        rels_update: PolicySpec::default_spec(),
        updated_at: Vec::new(),
        rel_mode: RelMode::Keyed,
        merge_keys: Default::default(),
        rel_keys: Default::default(),
        unkeyed_labels: UnkeyedAction::Skip,
        allow_plaintext: false,
        dry_run: false,
    }
}

/// The completed report of a push expected to succeed: a partial outcome
/// fails the test with the remote failure and the report of what landed.
pub(crate) fn completed(outcome: PushOutcome) -> relate_load::PushReport {
    match outcome {
        PushOutcome::Completed(report) => report,
        PushOutcome::Partial { report, error } => {
            panic!("push failed: {error}; report {report:?}")
        }
    }
}

/// An empty v2 response body — the shape a pre-read or write of nothing
/// answers; the one builder's spelling, a row list with neither fields
/// nor rows.
pub(crate) fn empty_body() -> String {
    rows_body(&[], Vec::new())
}

/// A typed pre-read body for one entity's keyed rows, with optional
/// `--updated-at` candidate values.
pub(crate) fn rows_body(fields: &[&str], values: Vec<Vec<Json>>) -> String {
    json!({
        "data": {"fields": fields, "values": values},
        "errors": [],
    })
    .to_string()
}

/// The `String` typed envelope of one fixture cell — the one kind the
/// pre-read fixture bodies carry. Total by construction: a non-string
/// cell cannot silently pass through unwrapped (the module family's own
/// loud-lookup policy); a fixture needing another tag spells it.
pub(crate) fn t(value: &str) -> Json {
    json!({"$type": "String", "_value": value})
}

/// One entity's report row, by name.
pub(crate) fn entity<'a>(
    report: &'a relate_load::PushReport,
    name: &str,
) -> &'a relate_load::EntityReport {
    report
        .entities
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("entity {name:?} missing from {report:?}"))
}
