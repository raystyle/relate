//! End-to-end tests for `relate push` (ADR-0401): the spawned binary
//! against the shared loopback Query API fixtures, seeded local stores,
//! and the usage-error convention.

#![cfg(feature = "push")]

use crate::support;

use relate_test_support::loopback::{spawn_capture_server, spawn_scripted_responses};
use std::path::{Path, PathBuf};
use support::{run_cli, tempdir, CliRunOptions as Opts};

const EMPTY_BODY: &str = r#"{"data":{"fields":[],"values":[]},"errors":[]}"#;

fn write_env_file(home: &Path, port: u16) -> PathBuf {
    let env_path = home.join("n.env");
    std::fs::write(
        &env_path,
        format!("NEO4J_URI=http://127.0.0.1:{port}\nNEO4J_USERNAME=neo4j\nNEO4J_PASSWORD=pw\n"),
    )
    .unwrap();
    env_path
}

/// Seed the movies-shaped store the scenarios push: Person keyed by name,
/// Movie keyed by title, two ACTED_IN rels.
fn seed_movies(home: &Path, db: &Path) {
    let statements = [
        "CREATE CONSTRAINT m_title IF NOT EXISTS FOR (m:Movie) REQUIRE m.title IS UNIQUE",
        "CREATE CONSTRAINT p_name IF NOT EXISTS FOR (p:Person) REQUIRE p.name IS UNIQUE",
        "CREATE (:Person {name: 'Tom'})",
        "CREATE (:Person {name: 'Meg'})",
        "CREATE (:Movie {title: 'Sleepless'})",
        "CREATE (:Movie {title: 'Youve'})",
        "MATCH (p:Person {name: 'Tom'}), (m:Movie {title: 'Sleepless'}) CREATE (p)-[:ACTED_IN]->(m)",
        "MATCH (p:Person {name: 'Meg'}), (m:Movie {title: 'Youve'}) CREATE (p)-[:ACTED_IN]->(m)",
    ];
    for statement in statements {
        let (status, _, stderr) =
            run_cli(Opts::new(&["--database", db.to_str().unwrap(), statement]).in_home(home));
        assert!(status.success(), "seed {statement} failed: {stderr}");
    }
}

fn push_args<'a>(env: &'a Path, db: &'a Path, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "push",
        "--to",
        env.to_str().unwrap(),
        "--database",
        db.to_str().unwrap(),
    ];
    args.extend(extra.iter().copied());
    args
}

#[test]
fn test_help_lists_push() {
    let home = tempdir();
    let (status, stdout, stderr) = run_cli(Opts::new(&["push", "--help"]).in_home(home.path()));
    assert!(status.success(), "push --help failed: {stderr}");
    assert!(
        stdout.starts_with("Usage: relate push --to CREDS"),
        "expected the push synopsis, got: {stdout}"
    );
    for flag in [
        "--labels",
        "--types",
        "--batch-size",
        "--nodes-update",
        "--rels-update",
        "--updated-at",
        "--rel-mode",
        "--merge-key",
        "--rel-key",
        "--unkeyed-labels",
        "--dry-run",
        "--json",
        "--allow-plaintext",
    ] {
        assert!(stdout.contains(flag), "{flag} missing from push --help");
    }
}

#[test]
fn test_push_requires_to_and_database() {
    let home = tempdir();
    let (status, _, stderr) =
        run_cli(Opts::new(&["push", "--database", "./graph"]).in_home(home.path()));
    assert_eq!(status.code(), Some(2));
    assert!(stderr.contains("--to"), "expected the --to error: {stderr}");
    let (status, _, stderr) = run_cli(Opts::new(&["push", "--to", "n.env"]).in_home(home.path()));
    assert_eq!(status.code(), Some(2));
    assert!(
        stderr.contains("--database"),
        "expected --database: {stderr}"
    );
}

#[test]
fn test_push_rejects_memory_and_multiple_selectors() {
    let home = tempdir();
    let (status, _, stderr) = run_cli(
        Opts::new(&["push", "--to", "n.env", "--database", ":memory:"]).in_home(home.path()),
    );
    assert_eq!(status.code(), Some(2));
    assert!(
        stderr.contains(":memory:"),
        "expected :memory: refusal: {stderr}"
    );
    let (status, _, stderr) = run_cli(
        Opts::new(&[
            "push",
            "--to",
            "n.env",
            "--database",
            "./g",
            "--labels",
            "Movie",
            "--types",
            "T",
        ])
        .in_home(home.path()),
    );
    assert_eq!(status.code(), Some(2));
    assert!(
        stderr.contains("one of --query"),
        "expected the selector error: {stderr}"
    );
}

#[test]
fn test_push_rejects_unknown_flag() {
    let home = tempdir();
    let (status, _, stderr) = run_cli(
        Opts::new(&["push", "--bogus", "--to", "n.env", "--database", "./g"]).in_home(home.path()),
    );
    assert_eq!(status.code(), Some(2));
    assert!(
        stderr.contains("unexpected argument to push: --bogus"),
        "expected the unknown-flag error: {stderr}"
    );
}

/// ADR-0118 §3's policy, mirrored from pull: push always works in the
/// `neo4j` namespace, so `--namespace` is rejected in both positions.
#[test]
fn test_push_rejects_namespace() {
    let home = tempdir();
    // Post-verb: the flag is simply unknown to the push grammar.
    let (status, _, stderr) = run_cli(
        Opts::new(&[
            "push",
            "--namespace",
            "system",
            "--to",
            "n.env",
            "--database",
            "./g",
        ])
        .in_home(home.path()),
    );
    assert_eq!(status.code(), Some(2));
    assert!(
        stderr.contains("unexpected argument to push: --namespace"),
        "expected --namespace reported as unknown to push: {stderr}"
    );
    // Pre-verb: the main flag loop consumed it; push rejects it with its
    // own message, exactly as pull does (ADR-0118 §3).
    let (status, _, stderr) = run_cli(
        Opts::new(&[
            "--namespace",
            "system",
            "push",
            "--to",
            "n.env",
            "--database",
            "./g",
        ])
        .in_home(home.path()),
    );
    assert_eq!(status.code(), Some(2));
    assert!(
        stderr.contains(
            "Error: --namespace is not valid with push (push always reads the neo4j namespace)"
        ),
        "expected the pre-verb --namespace rejection: {stderr}"
    );
}

/// A dry run prints the plan and never touches the remote (ADR-0401 §6):
/// the capture server records zero requests.
#[test]
fn test_push_dry_run_touches_nothing() {
    let home = tempdir();
    let db = home.path().join("graph");
    seed_movies(home.path(), &db);
    let (server, port) = spawn_capture_server("200 OK", EMPTY_BODY);
    let env = write_env_file(home.path(), port);
    let (status, stdout, stderr) =
        run_cli(Opts::new(&push_args(&env, &db, &["--dry-run"])).in_home(home.path()));
    assert!(status.success(), "dry run failed: {stderr}");
    assert!(
        stdout.contains("Movie") && stdout.contains("Person"),
        "expected the plan entities, got: {stdout}"
    );
    assert!(
        stdout.contains("dry run: 3 entities, 6 rows planned; nothing was sent"),
        "expected the dry-run summary, got: {stdout}"
    );
    assert!(
        stdout.contains("MERGE (n:`Movie` {`title`: row.key.`title`})"),
        "expected the statement shape in the plan, got: {stdout}"
    );
    assert_eq!(
        server.request_count(),
        0,
        "a dry run must not send anything"
    );
}

/// The first push writes the scoped graph; the report table names the
/// entities and the summary the statements (ADR-0401 §6).
#[test]
fn test_push_creates_the_scoped_graph() {
    let home = tempdir();
    let db = home.path().join("graph");
    seed_movies(home.path(), &db);
    let (server, port) = spawn_capture_server("200 OK", EMPTY_BODY);
    let env = write_env_file(home.path(), port);
    let (status, stdout, stderr) =
        run_cli(Opts::new(&push_args(&env, &db, &[])).in_home(home.path()));
    assert!(status.success(), "push failed: {stderr}");
    assert!(
        stdout.contains("(Person)-[:ACTED_IN]->(Movie)"),
        "expected the rel group row, got: {stdout}"
    );
    assert!(
        stdout.contains("pushed 6 rows in 3 statements"),
        "expected the summary, got: {stdout}"
    );
    assert_eq!(
        server.request_count(),
        6,
        "one pre-read and one write per entity"
    );
    // Every write carries the typed parameter media type.
    for body in server.bodies() {
        assert!(body.contains("statement"), "{body:?}");
    }
    server.stop();
}

/// `--json` prints the machine form: one JSON object with per-entity
/// counters (ADR-0401 §6).
#[test]
fn test_push_json_report() {
    let home = tempdir();
    let db = home.path().join("graph");
    seed_movies(home.path(), &db);
    let (server, port) = spawn_capture_server("200 OK", EMPTY_BODY);
    let env = write_env_file(home.path(), port);
    let (status, stdout, stderr) =
        run_cli(Opts::new(&push_args(&env, &db, &["--json"])).in_home(home.path()));
    assert!(status.success(), "push --json failed: {stderr}");
    let json: serde_json::Value = serde_json::from_str(stdout.trim()).expect("one JSON object");
    let entities = json["entities"].as_array().expect("entities array");
    assert_eq!(entities.len(), 3);
    let person = entities
        .iter()
        .find(|e| e["entity"] == "Person")
        .expect("Person entity");
    assert_eq!(person["created"], 2);
    assert_eq!(person["mergeKey"][0], "name");
    assert_eq!(json["rowsSent"], 6);
    assert_eq!(json["dryRun"], false);
    server.stop();
}

/// `--updated-at`: a strictly newer remote row is skipped and counted
/// `remote-newer` (ADR-0401 §4).
#[test]
fn test_push_updated_at_skips_remote_newer() {
    let home = tempdir();
    let db = home.path().join("graph");
    seed_movies(home.path(), &db);
    let (status, _, stderr) = run_cli(
        Opts::new(&[
            "--database",
            db.to_str().unwrap(),
            "MATCH (p:Person) SET p.updatedAt = date('2024-01-02')",
        ])
        .in_home(home.path()),
    );
    assert!(status.success(), "seed updatedAt failed: {stderr}");
    // The remote's rows are newer for both persons.
    let body = r#"{"data":{"fields":["k0","c0"],"values":[[{"$type":"String","_value":"Tom"},{"$type":"Date","_value":"2024-01-03"}],[{"$type":"String","_value":"Meg"},{"$type":"Date","_value":"2024-01-03"}]]},"errors":[]}"#;
    let (server, port) = spawn_capture_server("200 OK", body);
    let env = write_env_file(home.path(), port);
    let (status, stdout, stderr) = run_cli(
        Opts::new(&push_args(
            &env,
            &db,
            &["--labels", "Person", "--updated-at", "updatedAt", "--json"],
        ))
        .in_home(home.path()),
    );
    assert!(status.success(), "push failed: {stderr}");
    let json: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let person = &json["entities"][0];
    assert_eq!(person["skipped"]["remoteNewer"], 2);
    assert_eq!(person["updated"], 0);
    assert_eq!(json["rowsSent"], 0, "nothing to write");
    server.stop();
}

/// A relabeling of the same policy vocabulary: `--nodes-update skip`
/// counts existing entities as policy-skips instead of writing them.
#[test]
fn test_push_skip_policy_skips_existing() {
    let home = tempdir();
    let db = home.path().join("graph");
    seed_movies(home.path(), &db);
    let body = r#"{"data":{"fields":["k0"],"values":[[{"$type":"String","_value":"Tom"}],[{"$type":"String","_value":"Meg"}]]},"errors":[]}"#;
    let (server, port) = spawn_capture_server("200 OK", body);
    let env = write_env_file(home.path(), port);
    let (status, stdout, stderr) = run_cli(
        Opts::new(&push_args(
            &env,
            &db,
            &["--labels", "Person", "--nodes-update", "skip", "--json"],
        ))
        .in_home(home.path()),
    );
    assert!(status.success(), "push failed: {stderr}");
    let json: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(json["entities"][0]["skipped"]["policy"], 2);
    assert_eq!(json["rowsSent"], 0);
    server.stop();
}

/// The typed parameter envelopes the write request carries for the kinds
/// the real endpoint rejects when misspelled (REL8-2530/2531/2532): a
/// `datetime()` (UTC zone), the VECTOR `coordinatesType` vocabulary, and
/// the ±∞ FLOAT spellings each answered HTTP 400 on a real Query API
/// (neo4j 2026.10) before the encoder spoke the server's dialect. The
/// loopback server here accepts anything, so the exact envelopes are
/// pinned on the captured request bodies — the pipeline-level check
/// (seed → collect → encode → request) over the encoder's own unit table.
#[test]
fn test_push_writes_the_query_api_typed_envelopes() {
    let home = tempdir();
    let db = home.path().join("graph");
    let statements = [
        "CREATE CONSTRAINT t_id IF NOT EXISTS FOR (t:Typed) REQUIRE t.id IS UNIQUE",
        "CREATE (:Typed {id: 't1', \
             v: datetime(), \
             vi8: vector([1, 2, 3], 3, INT8), \
             vf: vector([1.0, 2.0], 2, FLOAT), \
             inf: 1.0 / 0.0, \
             dur: duration('P1Y2M3DT4H5M6.5S'), \
             pt: point({x: 1.2, y: 3.4})})",
        "MATCH (t:Typed) RETURN count(t) AS nodes",
    ];
    for statement in statements {
        support::seed_database(home.path(), &db, &[], statement);
    }
    let (server, port) = spawn_capture_server("200 OK", EMPTY_BODY);
    let env = write_env_file(home.path(), port);
    let (status, _, stderr) = run_cli(Opts::new(&push_args(&env, &db, &[])).in_home(home.path()));
    assert!(status.success(), "push failed: {stderr}");
    let bodies = server.bodies();
    let write = bodies
        .iter()
        .find(|b| b.contains("MERGE"))
        .expect("a write request body");
    let json: serde_json::Value = serde_json::from_str(write).expect("one JSON request body");
    let row = &json["parameters"]["rows"]["_value"][0]["_value"];
    assert_eq!(
        row["key"],
        serde_json::json!({"$type": "Map", "_value": {"id": {"$type": "String", "_value": "t1"}}}),
        "the merge key travels as a typed Map"
    );
    let props = &row["props"]["_value"];
    // datetime() resolves through UTC: an offset-only spelling under the
    // OffsetDateTime tag, mirroring the server's own emission — a
    // ZonedDateTime envelope with an offset-only _value answers 400.
    assert_eq!(props["v"]["$type"], "OffsetDateTime", "{write}");
    assert!(
        props["v"]["_value"].as_str().unwrap().ends_with('Z'),
        "{write}"
    );
    assert_eq!(
        props["vi8"],
        serde_json::json!({"$type": "Vector",
            "_value": {"coordinatesType": "INT8", "coordinates": ["1", "2", "3"]}}),
        "{write}"
    );
    assert_eq!(
        props["vf"],
        serde_json::json!({"$type": "Vector",
            "_value": {"coordinatesType": "FLOAT64", "coordinates": ["1.0", "2.0"]}}),
        "{write}"
    );
    assert_eq!(
        props["inf"],
        serde_json::json!({"$type": "Float", "_value": "Infinity"}),
        "{write}"
    );
    assert_eq!(
        props["dur"],
        serde_json::json!({"$type": "Duration", "_value": "P1Y2M3DT4H5M6.5S"}),
        "{write}"
    );
    assert_eq!(
        props["pt"],
        serde_json::json!({"$type": "Point", "_value": "SRID=7203;POINT (1.2 3.4)"}),
        "{write}"
    );
    server.stop();
}

/// The ticket's A/B, end to end (REL8-2534, ADR-0743): a store carrying
/// the encodable property types, pushed into a **served** remote, keeps
/// its Cypher types there — the push encoder's envelopes meet the serve
/// request fold's shared decoder. Before the shared decoder the push
/// "succeeded" while silently degrading types: the INT8 vector landed
/// `LIST<FLOAT NOT NULL>`, the `datetime()` a STRING.
#[cfg(all(unix, feature = "http", feature = "mcp"))]
#[test]
fn test_push_into_serve_keeps_cypher_types() {
    use relate_test_support::loopback::{exchange, post_with_content_type};
    use support::serve::{auth_header, free_port, graph_db, spawn_serve, wait_for_ports, AUTH};

    let home = tempdir();
    let db = home.path().join("graph");
    let statements = [
        "CREATE CONSTRAINT t_id IF NOT EXISTS FOR (t:Typed) REQUIRE t.id IS UNIQUE",
        "CREATE (:Typed {id: 't1', \
             d: date('2024-01-01'), \
             dt: datetime(), \
             dur: duration('P1Y2M3DT4H5M6.5S'), \
             u: uuid('550e8400-e29b-41d4-a716-446655440000'), \
             vi8: vector([1, 2, 3], 3, INT8), \
             pt: point({x: 1.2, y: 3.4})})",
    ];
    for statement in statements {
        support::seed_database(home.path(), &db, &[], statement);
    }
    // The served remote: a fresh store under its own home, behind the
    // serve suites' pinned credential.
    let serve_home = tempdir();
    let serve_db = graph_db(&serve_home);
    let http_port = free_port();
    let mcp_port = free_port();
    let server = spawn_serve(&serve_db, http_port, mcp_port, Some(AUTH));
    wait_for_ports(&[http_port, mcp_port]);
    let env = serve_home.path().join("serve.env");
    std::fs::write(
        &env,
        format!(
            "NEO4J_URI=http://127.0.0.1:{http_port}\nNEO4J_USERNAME=neo4j\nNEO4J_PASSWORD=s3cret\n"
        ),
    )
    .unwrap();
    let (status, _, stderr) =
        run_cli(Opts::new(&push_args(&env, &db, &[])).in_home(serve_home.path()));
    assert!(status.success(), "push into serve failed: {stderr}");

    // The served store's own answer: every pushed property answers with
    // its engine type (valueType is engine-side, so the UUID's wire
    // crossing cannot mask it), and the typed response carries the
    // vector's coordinate kind — not a LIST<FLOAT>.
    let types = r#"{"statement": "MATCH (t:Typed) RETURN valueType(t.d) AS d, valueType(t.u) AS u, valueType(t.vi8) AS vi8, valueType(t.dur) AS dur"}"#;
    let request = post_with_content_type(
        "/db/neo4j/query/v2",
        "application/vnd.neo4j.query.v1.2",
        types,
        &[("authorization", &auth_header())],
    );
    let (status, raw) = exchange(http_port, request.as_bytes());
    assert_eq!(status, 200, "{raw}");
    let served: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        served["data"]["values"],
        serde_json::json!([[
            "DATE NOT NULL",
            "UUID NOT NULL",
            "VECTOR<INTEGER8 NOT NULL>(3) NOT NULL",
            "DURATION NOT NULL",
        ]]),
        "{served}"
    );
    let echo = r#"{"statement": "MATCH (t:Typed) RETURN t.d AS d, t.vi8 AS vi8, t.dt AS dt"}"#;
    let request = post_with_content_type(
        "/db/neo4j/query/v2",
        "application/vnd.neo4j.query.v1.2",
        echo,
        &[
            ("accept", "application/vnd.neo4j.query.v1.2"),
            ("authorization", &auth_header()),
        ],
    );
    let (status, raw) = exchange(http_port, request.as_bytes());
    assert_eq!(status, 200, "{raw}");
    let served: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let [d, vi8, dt] = &served["data"]["values"][0].as_array().unwrap()[..] else {
        panic!("three cells: {served}");
    };
    assert_eq!(
        d,
        &serde_json::json!({"$type": "Date", "_value": "2024-01-01"}),
        "{served}"
    );
    assert_eq!(
        vi8,
        &serde_json::json!({"$type": "Vector",
            "_value": {"coordinatesType": "INT8", "coordinates": ["1", "2", "3"]}}),
        "{served}"
    );
    // `datetime()` resolves through UTC, so it travels and lands as the
    // offset-only spelling (the push encoder's mirrored split).
    assert_eq!(dt["$type"], "OffsetDateTime", "{served}");
    assert!(dt["_value"].as_str().unwrap().ends_with('Z'), "{served}");
    server.stop();
}

/// A pre-read failure fails closed with the remote's own error (ADR-0401
/// §4): exit 1, nothing written.
#[test]
fn test_push_pre_read_failure_fails_closed() {
    let home = tempdir();
    let db = home.path().join("graph");
    seed_movies(home.path(), &db);
    let (handle, port) = spawn_scripted_responses(
        "500 Internal Server Error",
        vec![r#"{"errors":[{"code":"Neo.DatabaseError","message":"boom"}]}"#],
    );
    let env = write_env_file(home.path(), port);
    let (status, _, stderr) = run_cli(Opts::new(&push_args(&env, &db, &[])).in_home(home.path()));
    assert_eq!(status.code(), Some(1), "the push must fail: {stderr}");
    assert!(
        stderr.contains("pre-read of Movie failed"),
        "expected the pre-read failure, got: {stderr}"
    );
    assert!(
        stderr.contains("boom"),
        "the remote's error is the reason: {stderr}"
    );
    handle.join().expect("scripted server thread");
}
