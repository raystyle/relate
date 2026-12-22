//! End-to-end tests for `relate query --classify` (ADR-0773, REL8-2806):
//! the statement is classified through `Connection::classify` instead of
//! executed, and the result renders through the normal formatter modes
//! exactly like an `EXPLAIN` run's — the plan table in table mode, the
//! plan object with the `queryType` key in the machine modes.

use crate::support;

use support::{json_of, run_cli, tempdir, CliRunOptions as Opts};

/// The one invocation every per-mode case shares: `query --classify --mode
/// <mode> "RETURN 2"`; the success check is the helper's, so callers read
/// the two outputs only.
fn classify_in(mode: &str) -> (String, String) {
    let (status, stdout, stderr) = run_cli(Opts::new(&[
        "query",
        "--classify",
        "--mode",
        mode,
        "RETURN 2",
    ]));
    assert!(status.success(), "classify --mode {mode} failed: {stderr}");
    (stdout, stderr)
}

#[test]
fn classify_renders_the_classification_in_every_mode() {
    // Table: the EXPLAIN shape — no data table on stdout, the plan table
    // on stderr (LABS-373's routing), echoing the statement as typed.
    let (stdout, stderr) = classify_in("table");
    assert!(stdout.is_empty(), "a classification has no rows: {stdout}");
    assert!(
        stderr.contains("Query: RETURN 2") && stderr.contains("ProduceResults"),
        "the plan table echoes the statement as typed: {stderr}"
    );

    // CSV: no columns, no rows — nothing to print (like an EXPLAIN).
    let (stdout, _) = classify_in("csv");
    assert!(
        stdout.trim().is_empty(),
        "a classification has no csv rows: {stdout}"
    );

    // json: the plan object alone (the EXPLAIN arm — no `data` key), the
    // classification under `queryType`.
    let (stdout, _) = classify_in("json");
    let out = json_of(&stdout);
    assert_eq!(out["queryType"], "r", "{stdout}");
    assert_eq!(out["plan"]["operatorType"], "ProduceResults", "{stdout}");
    assert!(out.get("data").is_none(), "the EXPLAIN arm: {stdout}");

    // jsonl: one final plan line, the same object.
    let (stdout, _) = classify_in("jsonl");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "one plan line, no rows: {stdout}");
    let out = json_of(lines[0]);
    assert_eq!(out["queryType"], "r", "{stdout}");
    assert_eq!(out["plan"]["operatorType"], "ProduceResults", "{stdout}");

    // envelope: the classification beside the plan, empty columns/rows.
    let (stdout, _) = classify_in("envelope");
    let out = json_of(&stdout);
    assert_eq!(out["queryType"], "r", "{stdout}");
    assert_eq!(out["columns"], serde_json::json!([]), "{stdout}");
    assert_eq!(out["rows"], serde_json::json!([]), "{stdout}");
    assert_eq!(out["plan"]["operatorType"], "ProduceResults", "{stdout}");

    // toon: the plan block with the queryType entry.
    let (stdout, _) = classify_in("toon");
    assert!(
        stdout.contains("plan:") && stdout.contains("queryType:\n  r\n"),
        "the toon plan block carries the classification: {stdout}"
    );
}

#[test]
fn classify_reports_the_write_a_profile_wraps_and_executes_nothing() {
    // ADR-0773: a PROFILE-prefixed write classifies as the write it wraps
    // through the plan-only path — `EXPLAIN PROFILE …` does not parse, so
    // this is the shape EXPLAIN-wrapping could never serve.
    let dir = tempdir();
    let db = dir.path().join("classify-db");
    let db = db.to_str().expect("tempdir path is UTF-8");
    let (status, stdout, stderr) = run_cli(Opts::new(&[
        "query",
        "--classify",
        "--mode",
        "json",
        "--database",
        db,
        "PROFILE CREATE (n)",
    ]));
    assert!(status.success(), "classify failed: {stderr}");
    assert_eq!(json_of(&stdout)["queryType"], "w", "{stdout}");

    // Nothing executed: the store holds zero nodes afterwards.
    let (status, stdout, stderr) = run_cli(Opts::new(&[
        "query",
        "--mode",
        "json",
        "--database",
        db,
        "MATCH (n) RETURN count(n) AS c",
    ]));
    assert!(status.success(), "count failed: {stderr}");
    assert_eq!(json_of(&stdout)["data"][0]["c"], 0, "{stdout}");
}

#[test]
fn classify_reports_a_syntax_error_exactly_like_a_plain_run() {
    // The statement as typed, the caret at the caller's column — no
    // EXPLAIN-wrapped echo (ADR-0773); stderr, the stdout error envelope
    // and the exit code are the plain run's, byte for byte.
    let (plain_status, plain_stdout, plain_stderr) = run_cli(Opts::new(&["MATCH (n RETURN n"]));
    let (status, stdout, stderr) =
        run_cli(Opts::new(&["query", "--classify", "MATCH (n RETURN n"]));
    assert_eq!(status.code(), Some(6), "a syntax error exits 6: {stderr}");
    assert_eq!(status.code(), plain_status.code(), "{stderr}");
    assert_eq!(stdout, plain_stdout, "the plain run's exact envelope");
    assert_eq!(stderr, plain_stderr, "the plain run's exact report");
    assert!(stderr.contains("MATCH (n RETURN n"), "{stderr}");
    assert!(!stderr.contains("EXPLAIN"), "no wrapped echo: {stderr}");
}

#[test]
fn classify_is_a_query_verb_flag_only() {
    // The bare path-first form has no `--classify` (the flag is scoped to
    // the `query` verb): the unknown-flag usage error, exit 2.
    let (status, stdout, stderr) = run_cli(Opts::new(&["--classify", "RETURN 2"]));
    assert_eq!(status.code(), Some(2), "{stderr}");
    assert!(stdout.is_empty(), "stdout: {stdout}");
    assert!(
        stderr.contains("Error: unknown flag: --classify"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Usage: relate [OPTIONS] [--database PATH] [QUERY]"),
        "{stderr}"
    );

    // The verb's own page lists it; the top-level page — the bare form's
    // documentation — does not.
    let (status, stdout, stderr) = run_cli(Opts::new(&["query", "--help"]));
    assert!(status.success(), "{stderr}");
    assert!(stdout.contains("--classify"), "query --help: {stdout}");
    let (status, stdout, stderr) = run_cli(Opts::new(&["--help"]));
    assert!(status.success(), "{stderr}");
    assert!(
        !stdout.contains("--classify"),
        "the top-level help documents no flag the bare form rejects: {stdout}"
    );
}

#[test]
fn classify_reports_dead_writes_and_load_csv_reads_as_r() {
    for (statement, expected) in [
        ("MATCH (n) WHERE false CREATE (:Zed)", "r"),
        ("MATCH (n) WHERE 1 = 2 SET n.a = 1", "r"),
        ("LOAD CSV FROM 'file:///x.csv' AS r RETURN r", "r"),
        ("MATCH (n) WITH n LIMIT 0 CREATE (:Zed)", "w"),
        ("UNWIND [] AS i CREATE (:Zed)", "w"),
        ("MATCH (n) WHERE 1 = 2 MERGE (:Zed)", "w"),
        ("CREATE (:Zed)", "w"),
    ] {
        let (status, stdout, stderr) = run_cli(Opts::new(&[
            "query",
            "--classify",
            "--mode",
            "json",
            statement,
        ]));
        assert!(status.success(), "{statement}: {stderr}");
        assert_eq!(json_of(&stdout)["queryType"], expected, "{statement}");
    }
}
