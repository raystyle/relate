//! End-to-end CLI tests for ADR-0807: `--load`, `-d ... --read-only`,
//! `--read-only=live`, `--snapshot-format markdown`, `--markdown-body-properties`,
//! `clone`, durable-target `--load`, and read-only `serve` over never-bootstrapped
//! markdown vaults with zero disk mutations on the source vault.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::support;
use relate_test_support::fs_snapshot::{snapshot_tree, EntrySnapshot};
use relate_test_support::markdown_vault::seed_markdown_wikilink_vault;
use support::{json_of, run_cli_in_home};

fn seeded_vault(root: &Path) -> (PathBuf, BTreeMap<String, EntrySnapshot>) {
    let vault = seed_markdown_wikilink_vault(root);
    let before = snapshot_tree(&vault);
    (vault, before)
}

fn assert_untouched(vault: &Path, before: &BTreeMap<String, EntrySnapshot>, context: &str) {
    assert_eq!(snapshot_tree(vault), *before, "{context} mutated the vault");
}

#[derive(Clone, Copy)]
enum OpenForm {
    Load,
    ReadOnly,
}

impl OpenForm {
    fn flags(self) -> &'static [&'static str] {
        match self {
            Self::Load => &["--load"],
            Self::ReadOnly => &["-d", "--read-only"],
        }
    }

    fn label(self) -> String {
        self.flags().join(" ")
    }

    fn args<'a>(self, vault: &'a str) -> Vec<&'a str> {
        let mut out: Vec<&'a str> = self.flags().to_vec();
        out.insert(1, vault);
        out
    }
}

fn assert_readonly_open_queries_and_refuses_writes(form: OpenForm) {
    let label = form.label();
    let home = tempfile::tempdir().unwrap();
    let (vault, before) = seeded_vault(home.path());
    let vault_str = vault.to_str().unwrap();
    let open_args = form.args(vault_str);

    let mut read_args = open_args.clone();
    read_args.extend([
        "-json",
        "-c",
        "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a.name AS src, b.name AS dst, a.body AS body",
    ]);
    let (status, stdout, stderr) = run_cli_in_home(&read_args, home.path());
    assert!(status.success(), "{label} read stderr: {stderr}");
    assert!(stdout.contains("Ada"), "{label} stdout: {stdout}");
    assert!(stdout.contains("Grace"), "{label} stdout: {stdout}");
    assert!(
        stdout.contains("Analytical engine pioneer."),
        "{label} stdout: {stdout}"
    );
    assert_untouched(&vault, &before, &label);

    let mut write_args = open_args;
    write_args.extend(["-c", "CREATE (:Person {name: 'Mary'})"]);
    let (status, _stdout, stderr) = run_cli_in_home(&write_args, home.path());
    assert_eq!(status.code(), Some(6), "{label} write stderr: {stderr}");
    assert!(
        stderr.contains("WriteOnReadOnlyAccessDatabase"),
        "{label} write stderr: {stderr}"
    );
    assert_untouched(&vault, &before, &format!("refused write on {label}"));
}

#[test]
fn load_unbootstrapped_vault_queries_refuses_writes_and_mutates_nothing() {
    assert_readonly_open_queries_and_refuses_writes(OpenForm::Load);
}

#[test]
fn database_read_only_on_unbootstrapped_vault_queries_refuses_writes_and_mutates_nothing() {
    assert_readonly_open_queries_and_refuses_writes(OpenForm::ReadOnly);
}

#[test]
fn read_only_live_on_unbootstrapped_vault_fails_cleanly_and_mutates_nothing() {
    let home = tempfile::tempdir().unwrap();
    let (vault, before) = seeded_vault(home.path());
    let vault_str = vault.to_str().unwrap();

    let (status, _stdout, stderr) = run_cli_in_home(
        &[
            "-d",
            vault_str,
            "--read-only=live",
            "-c",
            "MATCH (n) RETURN n",
        ],
        home.path(),
    );
    assert!(!status.success(), "expected failure for --read-only=live");
    assert!(
        stderr.contains("WAL") || stderr.contains("bootstrapped"),
        "expected WAL/bootstrapped error, got stderr: {stderr}"
    );
    assert_untouched(&vault, &before, "--read-only=live failure");
}

#[test]
fn empty_dir_read_only_requires_explicit_markdown_snapshot_format() {
    let home = tempfile::tempdir().unwrap();
    let empty = home.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let empty_str = empty.to_str().unwrap();

    // Without --snapshot-format markdown, read-only open of an empty dir fails.
    let (status, _stdout, stderr) = run_cli_in_home(
        &["-d", empty_str, "--read-only", "-c", "RETURN 1"],
        home.path(),
    );
    assert!(
        !status.success(),
        "empty dir without --snapshot-format markdown must fail"
    );
    assert!(
        stderr.contains("existing database"),
        "unexpected stderr: {stderr}"
    );
    assert!(
        snapshot_tree(&empty).is_empty(),
        "failed open must create nothing in empty dir"
    );

    // With --snapshot-format markdown, read-only open succeeds with 0 nodes.
    let (status, stdout, stderr) = run_cli_in_home(
        &[
            "-d",
            empty_str,
            "--read-only",
            "--snapshot-format",
            "markdown",
            "-json",
            "-c",
            "MATCH (n) RETURN count(n) AS c",
        ],
        home.path(),
    );
    assert!(status.success(), "stderr: {stderr}");
    let json = json_of(&stdout);
    assert_eq!(json["data"][0]["c"], serde_json::json!(0));
    assert!(
        snapshot_tree(&empty).is_empty(),
        "explicit markdown read-only open must create nothing in empty dir"
    );
}

#[test]
fn load_unbootstrapped_vault_applies_markdown_body_properties_with_zero_mutations() {
    let home = tempfile::tempdir().unwrap();
    let (vault, before) = seeded_vault(home.path());
    let vault_str = vault.to_str().unwrap();

    let (status, stdout, stderr) = run_cli_in_home(
        &[
            "--load",
            vault_str,
            "--markdown-body-properties",
            "Person=bio",
            "-json",
            "-c",
            "MATCH (p:Person {name: 'Ada'}) RETURN p.bio AS bio",
        ],
        home.path(),
    );
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        stdout.contains("Analytical engine pioneer."),
        "expected bio property from markdown body, got stdout: {stdout}"
    );
    assert_untouched(&vault, &before, "--load with --markdown-body-properties");
}

#[test]
fn clone_unbootstrapped_vault_to_bundle_leaves_source_untouched() {
    let home = tempfile::tempdir().unwrap();
    let (vault, before) = seeded_vault(home.path());
    let vault_str = vault.to_str().unwrap();
    let bundle = home.path().join("vault.rl");
    let bundle_str = bundle.to_str().unwrap();

    let (status, _stdout, stderr) = run_cli_in_home(&["clone", vault_str, bundle_str], home.path());
    assert!(status.success(), "relate clone failed: {stderr}");
    assert!(bundle.is_file(), "expected bundle file at {bundle:?}");
    assert_untouched(&vault, &before, "relate clone");

    let (status, stdout, stderr) = run_cli_in_home(
        &[
            "-d",
            bundle_str,
            "--read-only",
            "-json",
            "-c",
            "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a.name AS src, b.name AS dst",
        ],
        home.path(),
    );
    assert!(status.success(), "querying cloned bundle failed: {stderr}");
    assert!(stdout.contains("Ada"), "stdout: {stdout}");
    assert!(stdout.contains("Grace"), "stdout: {stdout}");
}

#[test]
fn durable_target_load_from_unbootstrapped_vault_clones_and_leaves_source_untouched() {
    let home = tempfile::tempdir().unwrap();
    let (vault, before) = seeded_vault(home.path());
    let vault_str = vault.to_str().unwrap();
    let dest = home.path().join("cloned-dest");
    let dest_str = dest.to_str().unwrap();

    let (status, stdout, stderr) = run_cli_in_home(
        &[
            "--load",
            vault_str,
            "-d",
            dest_str,
            "-json",
            "-c",
            "CREATE (:Person {name: 'Mary'}); MATCH (p:Person) RETURN count(p) AS c",
        ],
        home.path(),
    );
    assert!(status.success(), "durable --load failed: {stderr}");
    assert!(dest.is_dir(), "expected destination directory at {dest:?}");
    assert!(stdout.contains('3'), "expected 3 Person nodes: {stdout}");
    assert_untouched(&vault, &before, "durable-target --load");
}

#[cfg(all(feature = "http", feature = "mcp"))]
#[test]
fn serve_read_only_unbootstrapped_vault_answers_reads_refuses_writes_and_mutates_nothing() {
    use relate_test_support::loopback::{exchange, post};
    use support::serve::{auth_header, free_port, spawn_serve_with, wait_for_ports, AUTH};

    let dir = tempfile::tempdir().unwrap();
    let (vault, before) = seeded_vault(dir.path());
    let vault_str = vault.to_str().unwrap();

    let http_port = free_port();
    let mcp_port = free_port();
    let child = spawn_serve_with(vault_str, http_port, mcp_port, Some(AUTH), &["--read-only"]);
    wait_for_ports(&[http_port, mcp_port]);

    let (status, body) = exchange(
        http_port,
        post(
            "/db/neo4j/query/v2",
            r#"{"statement": "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a.name, b.name"}"#,
            Some(&auth_header()),
        )
        .as_bytes(),
    );
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("Ada") && body.contains("Grace"), "{body}");

    let (status, body) = exchange(
        http_port,
        post(
            "/db/neo4j/query/v2",
            r#"{"statement": "CREATE (:Person {name: 'Nope'})"}"#,
            Some(&auth_header()),
        )
        .as_bytes(),
    );
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("read-only"), "{body}");

    child.stop();

    assert_untouched(&vault, &before, "relate serve --read-only");
}
