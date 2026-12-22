//! The ontology preview opt-in end to end through the CLI binary
//! (ADR-0378): with `RELATE_PREVIEW` absent every `db.ontology.*` call
//! fails with ADR-0371's authored preview error and `SHOW PROCEDURES` hides
//! the four rows; with `RELATE_PREVIEW=ontology` the document
//! round-trips and the rows are listed. A stored document survives
//! reopening under the gate — the gate governs callability, not stored
//! state — and an unknown feature name fails the open loudly, naming the
//! registry.
//!
//! Every CLI invocation goes through the shared [`support::run_cli`]
//! harness, whose [`support::cli_command`] scrubs the ambient
//! `RELATE_PREVIEW` before the gate-on value below is applied, so a
//! developer shell that exports the opt-in cannot turn a gate-off assertion
//! into a gate-on one. The one PTY probe goes through
//! [`support::assert_pty_driver_ok`] instead; [`support::pty_command`] applies
//! the same scrub to the Python driver whose environment the PTY child
//! inherits.

use crate::support;

use std::process::ExitStatus;

use relate_ontology::MAX_SUPPORTED_SPEC_VERSION;
use serde_json::Value;
use support::{run_cli, CliRunOptions};

/// ADR-0371's authored disabled-feature text for the `ontology` row; the
/// gate-off assertions pin it byte-for-byte.
const DISABLED: &str = "semantic error: SemanticError: preview feature 'ontology' is not \
     enabled: set RELATE_PREVIEW=ontology";

/// The four procedures ADR-0378 gates, in the registry's listing order.
const ONTOLOGY_PROCEDURES: [&str; 4] = [
    "db.ontology.set",
    "db.ontology.get",
    "db.ontology.drop",
    "db.ontology.apply",
];

/// The gate-on environment: the opt-in the document family requires.
const GATE_ON: &[(&str, &str)] = &[("RELATE_PREVIEW", "ontology")];

/// A fresh tempdir and the store path inside it, in the argv form the CLI
/// expects. The returned guard must outlive every run against the store.
fn fresh_store() -> (tempfile::TempDir, String) {
    let dir = support::tempdir();
    let store = dir.path().join("store");
    let store = store.to_str().expect("utf-8 temp path").to_string();
    (dir, store)
}

/// One gate-on `db.ontology.set` of the fixture document into `db`, in the
/// suite's JSONL output mode, opted in through `RELATE_PREVIEW`. Returns
/// the document value a later `get` must serve: what the store actually
/// serves back after the `set` — the codec's canonical form of the
/// fixture — parsed once here, so the later legs pin that the served form
/// is stable across reopens (the storage contract), without the test
/// restating the codec's canonical form.
fn store_ontology(db: &str) -> Value {
    store_ontology_via(db, &[], GATE_ON)
}

/// [`store_ontology`] with the opt-in source named: `opt_in` extra argv
/// (the `--preview` flag form) and `envs` (the variable form) — the one
/// set + get round trip every opt-in source drives.
fn store_ontology_via(db: &str, opt_in: &[&str], envs: &[(&str, &str)]) -> Value {
    let document = ontology_document();
    let param = ontology_param(&document);

    let mut set = vec![
        "query",
        "CALL db.ontology.set($ontology)",
        "--param",
        param.as_str(),
    ];
    set.extend_from_slice(opt_in);
    set.extend_from_slice(&["--mode", "jsonl", "-d", db]);
    let (status, _stdout, stderr) = run_cli(CliRunOptions::new(&set).with_envs(envs));
    assert!(status.success(), "db.ontology.set failed: {stderr}");

    let mut get = vec![
        "query",
        "CALL db.ontology.get('json') YIELD ontology RETURN ontology",
    ];
    get.extend_from_slice(opt_in);
    get.extend_from_slice(&["--mode", "jsonl", "-d", db]);
    let (status, stdout, stderr) = run_cli(CliRunOptions::new(&get).with_envs(envs));
    assert!(status.success(), "db.ontology.get failed: {stderr}");
    returned_ontology(&stdout)
}

/// The suite's one reader of the resolved `relate.preview.ontology`
/// setting row: the name + description read against `db`, with `extra`
/// argv (an opt-in flag, `--read-only`), asserted to succeed. Returns the
/// JSONL output; each test asserts only its own fact about the row.
fn ontology_setting_row(db: &str, extra: &[&str]) -> String {
    let mut argv = vec![
        "query",
        "SHOW SETTINGS YIELD name, description WHERE name = 'relate.preview.ontology' \
         RETURN name, description",
    ];
    argv.extend_from_slice(extra);
    argv.extend_from_slice(&["--mode", "jsonl", "-d", db]);
    let (status, stdout, stderr) = run_cli(CliRunOptions::new(&argv));
    assert!(status.success(), "SHOW SETTINGS failed: {stderr}");
    stdout
}

/// The valid main-shape Ontology Graph Spec 1.0.0 document the tests store
/// (ADR-0364): a key property and a required property on one node type.
fn ontology_document() -> String {
    let path = format!(
        "{}/tests/fixtures/ontology.json",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
}

/// `--param ontology=<the document as a JSON string>`; `set` takes the
/// document as a STRING parameter, not as a map.
fn ontology_param(document: &str) -> String {
    format!(
        "ontology={}",
        serde_json::to_string(document).expect("a document serializes as a JSON string")
    )
}

fn rows(stdout: &str) -> Vec<Value> {
    // LABS-1120: the stream's timing terminal line is metadata, not a row
    // (the one typed discriminator, `support::timing_terminal_line`).
    stdout
        .lines()
        .filter(|line| !support::timing_terminal_line(line))
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("row is JSON: {e}: {line}"))
        })
        .collect()
}

/// `db.ontology.get(...)`'s single row, with the `ontology` column parsed as
/// the document JSON it carries. The column is a string even when the stored
/// bytes are canonical JSON, so parse before comparing: the CLI may return
/// the stored bytes and the test must not treat formatting as content.
fn returned_ontology(stdout: &str) -> Value {
    let rows = rows(stdout);
    assert_eq!(rows.len(), 1, "get returns exactly one row: {stdout}");
    let document = rows[0]["ontology"]
        .as_str()
        .unwrap_or_else(|| panic!("get's ontology column is a string: {stdout}"));
    serde_json::from_str(document)
        .unwrap_or_else(|e| panic!("the returned ontology is JSON: {e}: {document}"))
}

fn procedure_names(stdout: &str) -> Vec<String> {
    rows(stdout)
        .into_iter()
        .map(|row| {
            row["name"]
                .as_str()
                .expect("every SHOW PROCEDURES row carries a name")
                .to_string()
        })
        .collect()
}

fn assert_disabled(status: ExitStatus, stderr: &str) {
    assert_eq!(status.code(), Some(6), "stderr: {stderr}");
    assert!(
        stderr.contains(DISABLED),
        "expected the authored preview error on stderr, got: {stderr}"
    );
}

#[test]
fn gate_off_rejects_calls_and_hides_the_ontology_rows() {
    let (_dir, db) = fresh_store();

    let (status, _stdout, stderr) = run_cli(CliRunOptions::new(&[
        "query",
        "CALL db.ontology.get()",
        "--mode",
        "jsonl",
        "-d",
        db.as_str(),
    ]));
    assert_disabled(status, &stderr);

    let (status, stdout, stderr) = run_cli(CliRunOptions::new(&[
        "query",
        "SHOW PROCEDURES YIELD name",
        "--mode",
        "jsonl",
        "-d",
        db.as_str(),
    ]));
    assert!(status.success(), "SHOW PROCEDURES failed: {stderr}");
    assert!(
        !stdout.contains("db.ontology."),
        "the disabled gate lists no db.ontology.* row: {stdout}"
    );
    assert!(
        !procedure_names(&stdout).is_empty(),
        "the catalog still lists the other procedures: {stdout}"
    );
}

/// The reviewer-visible symptom of an inherited opt-in is a PTY child's
/// `SHOW PROCEDURES` listing the gated family. This runs the real PTY path
/// under the suite's own environment: with `RELATE_PREVIEW` exported the
/// child must still see the gate off, because [`support::pty_command`]
/// scrubs the Python driver before `pty_driver.fork_exec` copies its
/// `os.environ`. The gate assertion (no `db.ontology.*` row, catalog still
/// rendered) lives in `tests/support/pty_env_probe.py`; the driver's `OK` is
/// [`support::assert_pty_driver_ok`]'s assertion.
#[cfg(unix)]
#[test]
fn pty_child_cannot_see_an_inherited_preview_opt_in() {
    let binary = support::binary_path_str();
    support::assert_pty_driver_ok("pty_env_probe.py", &[&binary]);
}

#[test]
fn gate_on_stores_reads_and_lists_the_ontology_family() {
    let (_dir, db) = fresh_store();
    let expected = store_ontology(&db);

    let (status, stdout, stderr) = run_cli(
        CliRunOptions::new(&[
            "query",
            "CALL db.ontology.get('json') YIELD ontology RETURN ontology",
            "--mode",
            "jsonl",
            "-d",
            db.as_str(),
        ])
        .with_envs(GATE_ON),
    );
    assert!(status.success(), "db.ontology.get failed: {stderr}");
    assert_eq!(returned_ontology(&stdout), expected);

    let (status, stdout, stderr) = run_cli(
        CliRunOptions::new(&[
            "query",
            "SHOW PROCEDURES YIELD name",
            "--mode",
            "jsonl",
            "-d",
            db.as_str(),
        ])
        .with_envs(GATE_ON),
    );
    assert!(status.success(), "SHOW PROCEDURES failed: {stderr}");
    let names = procedure_names(&stdout);
    for name in ONTOLOGY_PROCEDURES {
        assert!(
            names.iter().any(|listed| listed == name),
            "expected {name} in SHOW PROCEDURES, got: {stdout}"
        );
    }
}

/// ADR-0741: the capability listing carries the mirrored ontology row
/// only under the opt-in. The gate-off leg proves the listing still
/// answers its always-on rows with no `ontology.*` name; the gate-on leg
/// answers `ontology.supported_version` with the supported spec version.
#[test]
fn list_capabilities_carries_the_ontology_row_only_under_the_opt_in() {
    let (_dir, db) = fresh_store();

    let (status, stdout, stderr) = run_cli(CliRunOptions::new(&[
        "query",
        "CALL dbms.listCapabilities() YIELD name RETURN name",
        "--mode",
        "jsonl",
        "-d",
        db.as_str(),
    ]));
    assert!(status.success(), "the gate-off listing failed: {stderr}");
    assert!(
        stdout.contains("cypher.version"),
        "the always-on rows still answer: {stdout}"
    );
    assert!(
        !stdout.contains("ontology."),
        "the disabled gate lists no ontology row: {stdout}"
    );

    let (status, stdout, stderr) = run_cli(
        CliRunOptions::new(&[
            "query",
            "CALL dbms.listCapabilities() YIELD name, value \
             WHERE name = 'ontology.supported_version' RETURN value",
            "--mode",
            "jsonl",
            "-d",
            db.as_str(),
        ])
        .with_envs(GATE_ON),
    );
    assert!(status.success(), "the gate-on listing failed: {stderr}");
    let listed = rows(&stdout);
    assert_eq!(listed.len(), 1, "the listing answers one row: {stdout}");
    assert_eq!(
        listed[0],
        serde_json::json!({ "value": MAX_SUPPORTED_SPEC_VERSION })
    );
}

#[test]
fn reopening_the_same_store_respects_the_gate() {
    let (_dir, db) = fresh_store();
    let expected = store_ontology(&db);

    // Reopened with the opt-in absent: the stored state opens and survives,
    // but the procedure surface is gated exactly as on a fresh store.
    let (status, _stdout, stderr) = run_cli(CliRunOptions::new(&[
        "query",
        "CALL db.ontology.get()",
        "--mode",
        "jsonl",
        "-d",
        db.as_str(),
    ]));
    assert_disabled(status, &stderr);

    // Reopened with the opt-in set: the same document is served again.
    let (status, stdout, stderr) = run_cli(
        CliRunOptions::new(&[
            "query",
            "CALL db.ontology.get('json') YIELD ontology RETURN ontology",
            "--mode",
            "jsonl",
            "-d",
            db.as_str(),
        ])
        .with_envs(GATE_ON),
    );
    assert!(
        status.success(),
        "db.ontology.get after reopen failed: {stderr}"
    );
    assert_eq!(returned_ontology(&stdout), expected);
}

fn assert_unknown_preview_warns_once(
    args: &[&str],
    envs: &[(&str, &str)],
    source_marker: &str,
    unknown: &str,
    enabled: &str,
) {
    let (status, stdout, stderr) = run_cli(CliRunOptions::new(args).with_envs(envs));
    assert!(status.success(), "{source_marker} stderr: {stderr}");
    assert!(
        stdout.contains(&format!("relate.preview.{enabled}")),
        "{source_marker} stdout: {stdout}"
    );
    assert_eq!(
        stderr
            .matches(&format!("unknown preview feature '{unknown}'"))
            .count(),
        1,
        "{source_marker} stderr: {stderr}"
    );
    assert!(
        stderr.contains("warning:")
            && stderr.contains(source_marker)
            && stderr.contains("known features:")
            && stderr.contains(enabled),
        "{source_marker} stderr: {stderr}"
    );
}

#[test]
fn unknown_preview_feature_warns_and_runs_for_env_flag_and_config() {
    let query = "SHOW SETTINGS YIELD name WHERE name = 'relate.preview.ontology' RETURN name";
    assert_unknown_preview_warns_once(
        &["query", query, "--mode", "jsonl", "-d", ":memory:"],
        &[("RELATE_PREVIEW", "ontology,bogus")],
        "RELATE_PREVIEW",
        "bogus",
        "ontology",
    );
    assert_unknown_preview_warns_once(
        &[
            "query",
            query,
            "--mode",
            "jsonl",
            "-d",
            ":memory:",
            "--preview",
            "ontology,bogus",
        ],
        &[],
        "--preview",
        "bogus",
        "ontology",
    );

    let (_dir, db) = fresh_store();
    std::fs::create_dir_all(&db).unwrap();
    std::fs::write(
        std::path::Path::new(&db).join("relate.yaml"),
        "version: 1\npreview:\n  - ontology\n  - bogus\n",
    )
    .unwrap();
    assert_unknown_preview_warns_once(
        &["query", query, "--mode", "jsonl", "-d", db.as_str()],
        &[],
        "relate.yaml",
        "bogus",
        "ontology",
    );
}

/// ADR-0719's typed carrier: `--preview NAME[,NAME]` opts one run in,
/// with no `RELATE_PREVIEW` — the set + get round trip serves the
/// document.
#[test]
fn the_preview_flag_opts_one_run_in() {
    let (_dir, db) = fresh_store();
    let served = store_ontology_via(&db, &["--preview", "ontology"], &[]);
    // The served form is the codec's canonical rendering of the set
    // document (store_ontology's own doc: never restate the canonical
    // form) — pin the identity, not the bytes.
    assert_eq!(
        served.get("id").and_then(Value::as_str),
        Some("example"),
        "the round-trip serves the set document"
    );
}

/// `SHOW SETTINGS` (an administration command) reports the flag run's
/// resolved row, and its description carries the provenance (ADR-0719):
/// the row names the typed opt-in.
#[test]
fn show_settings_reports_the_flag_row_and_its_provenance() {
    let (_dir, db) = fresh_store();
    let stdout = ontology_setting_row(&db, &["--preview", "ontology"]);
    assert!(
        stdout.contains("relate.preview.ontology"),
        "the resolved row is reported: {stdout}"
    );
    assert!(
        stdout.contains("enabled by the typed opt-in"),
        "the row's description names its source: {stdout}"
    );
}

/// Without any source the row is absent — an off feature is named by
/// nothing — and the family stays gated.
#[test]
fn without_any_source_no_row_is_reported_and_the_family_is_gated() {
    let (_dir, db) = fresh_store();
    let stdout = ontology_setting_row(&db, &[]);
    assert!(!stdout.contains("relate.preview"), "{stdout}");
    let (status, _stdout, stderr) = run_cli(CliRunOptions::new(&[
        "query",
        "CALL db.ontology.get()",
        "--mode",
        "jsonl",
        "-d",
        db.as_str(),
    ]));
    assert_disabled(status, &stderr);
}

/// ADR-0719's store-committed source: a `relate.yaml` with
/// `preview: [ontology]` at the store's root declares the surface —
/// every plain run against that store resolves it, no environment, no
/// flag: the store is the source.
#[test]
fn the_stores_relate_yaml_declares_the_surface() {
    let (_dir, db) = fresh_store();
    // Create the store first (a plain run), then commit the config
    // beside its files: an unknown root file is invisible to the
    // native codec's walk, sweep and checkpoint alike.
    let (status, _stdout, stderr) = run_cli(CliRunOptions::new(&[
        "query",
        "RETURN 1 AS n",
        "--mode",
        "jsonl",
        "-d",
        db.as_str(),
    ]));
    assert!(status.success(), "the store exists: {stderr}");
    std::fs::write(
        std::path::Path::new(&db).join("relate.yaml"),
        "version: 1\npreview:\n  - ontology\n",
    )
    .unwrap();

    let (status, stdout, stderr) = run_cli(CliRunOptions::new(&[
        "query",
        "SHOW PROCEDURES YIELD name",
        "--mode",
        "jsonl",
        "-d",
        db.as_str(),
    ]));
    assert!(status.success(), "{stderr}");
    assert!(
        stdout.contains("db.ontology.get"),
        "the store's declaration opts every plain run in: {stdout}"
    );
    let stdout = ontology_setting_row(&db, &[]);
    assert!(
        stdout.contains("relate.preview.ontology"),
        "the resolved row is reported: {stdout}"
    );
    // The provenance (ADR-0719): no env, no flag — the store's own
    // declaration is the named source.
    assert!(
        stdout.contains("enabled by the store's relate.yaml"),
        "the row's description names the store's declaration: {stdout}"
    );
}

/// ADR-0719 decision 8: a `.rl` bundle's contract changes through a
/// `relate.yaml` beside it — a writable run imports it in-band and
/// renames it `relate.loaded.yaml`; a read-only run then resolves the
/// bundle's own copy with no sidecar in sight.
#[test]
fn a_bundle_imports_the_relate_yaml_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("portable.rl");
    let bundle = bundle.to_str().unwrap();
    std::fs::write(
        dir.path().join("relate.yaml"),
        "version: 1\npreview:\n  - ontology\n",
    )
    .unwrap();
    let (status, _stdout, stderr) = run_cli(CliRunOptions::new(&[
        "query",
        "RETURN 1 AS n",
        "--mode",
        "jsonl",
        "-d",
        bundle,
    ]));
    assert!(status.success(), "the writable run imports: {stderr}");
    assert!(!dir.path().join("relate.yaml").exists());
    assert!(dir.path().join("relate.loaded.yaml").exists());

    let stdout = ontology_setting_row(bundle, &["--read-only"]);
    assert!(
        stdout.contains("relate.preview.ontology"),
        "the imported contract persisted in-band: {stdout}"
    );
}
