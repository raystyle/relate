//! End-to-end tests for the `envelope` output mode (ADR-0195).

use crate::support;

use support::{run_cli, CliRunOptions as Opts};

#[test]
fn test_envelope_mode_prints_columns_rows_and_truncated() {
    let (status, stdout, stderr) = run_cli(Opts::new(&[
        "--mode",
        "envelope",
        "RETURN 1 AS a, [1,2] AS l",
    ]));
    assert!(status.success(), "{stderr}");
    // LABS-1120: the envelope carries the timing block beside the rows —
    // one keyed `timings` object plus the `planCache` outcome — with
    // per-run numbers, so the shape is asserted structurally.
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(v["columns"], serde_json::json!(["a", "l"]));
    assert_eq!(v["columnTypes"], serde_json::json!(["INTEGER", "LIST"]));
    assert_eq!(v["rows"], serde_json::json!([{"a": 1, "l": [1, 2]}]));
    assert_eq!(v["truncated"], serde_json::json!(false));
    assert_eq!(v["notifications"], serde_json::json!([]));
    assert!(
        v["timings"]["parse_ms"].is_number(),
        "the timings object: {stdout}"
    );
    assert!(
        v["timings"]["lex_parse_ms"].is_number(),
        "the fine split rides: {stdout}"
    );
    assert_eq!(v["planCache"], serde_json::json!("miss"));
}

#[test]
fn test_envelope_mode_keeps_columns_for_an_empty_result() {
    let (status, stdout, stderr) = run_cli(Opts::new(&[
        "--mode",
        "envelope",
        "MATCH (n:Nope) RETURN n.p AS p",
    ]));
    assert!(status.success(), "{stderr}");
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(v["columns"], serde_json::json!(["p"]));
    assert_eq!(v["columnTypes"], serde_json::json!(["ANY"]));
    assert_eq!(v["rows"], serde_json::json!([]));
    assert_eq!(v["truncated"], serde_json::json!(false));
    assert!(
        v["timings"]["elapsed_ms"].is_number(),
        "the timings object: {stdout}"
    );
    assert_eq!(v["planCache"], serde_json::json!("miss"));
}

#[test]
fn test_envelope_mode_prints_one_line_per_statement() {
    let (status, stdout, _) = run_cli(Opts::new(&[
        "--mode",
        "envelope",
        "RETURN 1 AS a; RETURN 2 AS b",
    ]));
    assert!(status.success());
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "stdout: {stdout}");
    for (line, col) in lines.iter().zip(["a", "b"]) {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["columns"][0], col);
    }
}

#[test]
fn test_envelope_mode_failure_carries_the_error_envelope() {
    let (status, stdout, _) = run_cli(Opts::new(&["--mode", "envelope", "RETRN 1"]));
    assert_eq!(status.code(), Some(6));
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(v["error"]["code"], "validation_error");
}

#[test]
fn test_json_and_jsonl_modes_are_unchanged_by_the_envelope_mode() {
    // Piped stdout renders compact JSON (ADR-0240). LABS-1120: a result
    // with its timing block rides the wrapper in `json` (`data` beside
    // the riders); the jsonl stream is the row alone — its terminal
    // timing line is the `--timings` opt-in (ADR-0581).
    let (_, json, _) = run_cli(Opts::new(&["--json", "RETURN 1 AS a"]));
    let v: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
    assert_eq!(v["data"], serde_json::json!([{"a": 1}]));
    assert!(
        v["timings"]["parse_ms"].is_number(),
        "the timing rider: {json}"
    );
    let (_, jsonl, _) = run_cli(Opts::new(&["--jsonl", "RETURN 1 AS a"]));
    assert_eq!(
        jsonl.lines().collect::<Vec<_>>(),
        ["{\"a\":1}"],
        "the row is the whole jsonl stream: {jsonl}"
    );
}

#[test]
fn test_invalid_mode_lists_envelope_among_the_choices() {
    let (status, _, stderr) = run_cli(Opts::new(&["--mode", "bogus", "RETURN 1"]));
    assert_eq!(status.code(), Some(2));
    assert!(
        stderr
            .contains("expected one of: table, csv, json, jsonl, envelope, markdown, cypher, toon"),
        "stderr: {stderr}"
    );
}

/// gh #1194 (the concluding-CALL columns fix): a standalone procedure call
/// on a fresh store answers its signature column even with no rows — the
/// envelope's own contract ("columns … present even when there are no
/// rows", docs/api/cli/spec.md) now holds for the standalone `CALL` shape
/// too, and both spellings agree (the `YIELD … RETURN` form beside it).
#[test]
fn test_envelope_mode_keeps_columns_for_a_standalone_call_with_no_rows() {
    for statement in [
        "CALL db.labels()",
        "CALL db.labels() YIELD label RETURN label",
    ] {
        let (status, stdout, stderr) = run_cli(Opts::new(&["--mode", "envelope", statement]));
        assert!(status.success(), "{stderr}");
        let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
        assert_eq!(v["columns"], serde_json::json!(["label"]), "{statement}");
        assert_eq!(v["columnTypes"], serde_json::json!(["ANY"]), "{statement}");
        assert_eq!(v["rows"], serde_json::json!([]), "{statement}");
        assert_eq!(v["truncated"], serde_json::json!(false), "{statement}");
    }
}

/// ADR-0987: the envelope carries the engine's own record of whether a
/// statement wrote, so a client holding only it can reproduce the
/// zero-effect note: `effect` is `attempted` exactly for a write that
/// applied nothing, and a catalog change is `applied` with every counter
/// zero, which counters plus query type alone could not say.
#[test]
fn test_envelope_reports_whether_the_statement_wrote() {
    // (statement, queryType, effect, nodes_created)
    let cases = [
        ("RETURN 1 AS x", "r", "none", 0),
        ("MATCH (m:NoSuchLabel) DELETE m", "w", "attempted", 0),
        ("CREATE (:A)", "w", "applied", 1),
        (
            "ALTER DATABASE neo4j SET DEFAULT LANGUAGE CYPHER 25",
            "w",
            "applied",
            0,
        ),
        ("EXPLAIN CREATE (:B)", "w", "none", 0),
    ];
    for (statement, query_type, effect, nodes_created) in cases {
        let (status, stdout, stderr) = run_cli(Opts::new(&["--mode", "envelope", statement]));
        assert!(status.success(), "{statement}: {stderr}");
        let v = support::json_of(&stdout);
        assert_eq!(v["queryType"], query_type, "{statement}: {stdout}");
        assert_eq!(v["effect"], effect, "{statement}: {stdout}");
        assert_eq!(
            v["counters"]["nodes_created"], nodes_created,
            "{statement}: {stdout}"
        );
        let mut keys: Vec<&str> = v["counters"]
            .as_object()
            .expect("counters is an object")
            .keys()
            .map(String::as_str)
            .collect();
        let mut canonical: Vec<&str> = relate_model::wire::STAT_COUNTERS
            .iter()
            .map(|c| c.key)
            .collect();
        keys.sort_unstable();
        canonical.sort_unstable();
        assert_eq!(keys, canonical, "the canonical counters: {stdout}");
    }
}

/// Only the envelope gains `counters` and `effect`: every other machine
/// mode keeps its stdout shape.
#[test]
fn test_other_machine_modes_do_not_carry_the_effect() {
    for name in relate_formatter::Mode::names_in_order() {
        // Table owns the diagnostic writer, the envelope is the subject,
        // and speedscope needs a PROFILE plan.
        if matches!(name, "table" | "envelope" | "speedscope") {
            continue;
        }
        let (status, stdout, stderr) = run_cli(Opts::new(&["--mode", name, "RETURN 1 AS x"]));
        assert!(status.success(), "{name}: {stderr}");
        assert!(
            !stdout.contains("effect") && !stdout.contains("counters"),
            "{name}: {stdout}"
        );
    }
}
