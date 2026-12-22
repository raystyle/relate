//! End-to-end tests for the `--namespace` session flag (ADR-0118).

use crate::support;

use support::{run_cli, CliRunOptions as Opts};

/// The `ontology` preview opt-in: it gates the `db.ontology.*` procedures
/// only and never makes the hidden namespace visible (ADR-0830).
const GATE_ON: &[(&str, &str)] = &[("RELATE_PREVIEW", "ontology")];
/// Both sides of the `ontology` opt-in — the hidden-namespace contract
/// holds on each (ADR-0830).
const PREVIEW_STATES: [&[(&str, &str)]; 2] = [&[], GATE_ON];
/// The hidden namespace's name (ADR-0830).
const HIDDEN: &str = "system_ontologies";
/// The `--namespace` usage error for an unknown name: the expected list
/// names the listed namespaces only.
const UNKNOWN_HIDDEN: &str =
    "Error: invalid --namespace: unknown namespace 'system_ontologies' (expected neo4j or system)";
/// CE's `system` database refusal of a data read.
const SYSTEM_REFUSES_MATCH: &str = "The following unsupported clauses were used: MATCH.";

/// `SHOW DATABASES` from a session — `--namespace` when given, the
/// default session otherwise — lists exactly the two listed namespaces:
/// the hidden one never, run both without and with the `ontology` opt-in.
fn show_databases_lists_two_rows_from(namespace: Option<&str>) {
    let mut args = Vec::new();
    if let Some(namespace) = namespace {
        args.extend(["--namespace", namespace]);
    }
    args.extend(["--mode", "table", "-c", "SHOW DATABASES"]);
    for envs in PREVIEW_STATES {
        let (status, stdout, stderr) = run_cli(Opts::new(&args).with_envs(envs));
        assert!(status.success(), "SHOW DATABASES failed: {stderr}");
        for name in ["neo4j", "system"] {
            assert!(
                stdout.contains(name),
                "expected a row for {name}, got: {stdout}"
            );
        }
        assert!(
            !stdout.contains(HIDDEN),
            "the hidden namespace must not be listed, got: {stdout}"
        );
    }
}

#[test]
fn test_namespace_system_show_databases_lists_the_two_listed_rows() {
    show_databases_lists_two_rows_from(Some("system"));
}

#[test]
fn test_namespace_neo4j_show_databases_lists_the_two_listed_rows() {
    show_databases_lists_two_rows_from(Some("neo4j"));
}

#[test]
fn test_namespace_defaults_to_neo4j() {
    // No flag: the session namespace is neo4j, so writes land in the user
    // graph and SHOW DATABASES is not the default view.
    let (status, stdout, stderr) =
        run_cli(Opts::new(&["-c", "CREATE (n:Probe) RETURN count(n) AS c"]));
    assert!(status.success(), "default-namespace write failed: {stderr}");
    assert!(
        stdout.contains(r#"{"c":1}"#),
        "expected the write to succeed in neo4j, got: {stdout}"
    );
}

#[test]
fn test_namespace_applies_to_positional_query_and_piped_stdin() {
    // The flag applies in every invocation shape (positional query, piped
    // stdin): routed to `system`, a data read is refused in each of them.
    let (status, _stdout, stderr) = run_cli(Opts::new(&[
        "--namespace",
        "system",
        "MATCH (n) RETURN count(n) AS c",
    ]));
    assert_eq!(status.code(), Some(6), "stderr: {stderr}");
    assert!(
        stderr.contains(SYSTEM_REFUSES_MATCH),
        "expected the system-database refusal on stderr, got: {stderr}"
    );

    let home = tempfile::tempdir().expect("tempdir");
    let (status, _stdout, stderr) = run_cli(
        Opts::new(&["query", "--namespace", "system"])
            .in_home(home.path())
            .with_stdin(b"MATCH (n) RETURN count(n) AS c;"),
    );
    assert_eq!(status.code(), Some(6), "stderr: {stderr}");
    assert!(
        stderr.contains(SYSTEM_REFUSES_MATCH),
        "expected the system-database refusal on stderr, got: {stderr}"
    );
}

#[test]
fn test_namespace_names_are_case_insensitive() {
    show_databases_lists_two_rows_from(Some("SYSTEM"));
}

/// A `--namespace` rejection at flag parse: exit 2, the authored
/// `expected` line, then the usage text — before any store opens.
fn assert_namespace_usage_error(args: &[&str], expected: &str) {
    let (status, _stdout, stderr) = run_cli(Opts::new(args));
    assert_eq!(status.code(), Some(2), "{args:?} should exit 2: {stderr}");
    assert!(
        stderr.contains(expected),
        "expected {expected:?} on stderr, got: {stderr}"
    );
    assert!(
        stderr.contains("Usage: relate"),
        "expected the usage text after the error, got: {stderr}"
    );
}

#[test]
fn test_namespace_unknown_value_errors_with_usage_before_open() {
    assert_namespace_usage_error(
        &["--namespace", "nosuch"],
        "Error: invalid --namespace: unknown namespace 'nosuch' (expected neo4j or system)",
    );
}

#[test]
fn test_namespace_flag_before_command_word_is_validated() {
    // `pull` is not the first positional here, but the invalid flag value
    // must still fail in the main parse loop, before anything else runs.
    let (status, _stdout, stderr) = run_cli(Opts::new(&[
        "--namespace",
        "nosuch",
        "pull",
        "--query",
        "x",
        "./db",
    ]));
    assert_eq!(status.code(), Some(2), "invalid --namespace should exit 2");
    assert!(
        stderr.contains("Error: invalid --namespace: unknown namespace 'nosuch'"),
        "expected the invalid-value error on stderr, got: {stderr}"
    );
}

#[test]
fn test_namespace_missing_value_errors() {
    assert_namespace_usage_error(
        &["--namespace"],
        "Error: --namespace requires a value (neo4j or system)",
    );
}

#[test]
fn test_help_lists_namespace_flag() {
    let (status, stdout, stderr) = run_cli(Opts::new(&["--help"]));
    assert!(status.success(), "--help failed: {stderr}");
    assert!(
        stdout.contains("--namespace NAME") && stdout.contains("(neo4j|system; default neo4j)"),
        "expected --namespace with values and default in --help, got: {stdout}"
    );
    assert!(
        !stdout.contains(HIDDEN),
        "--help must not name the hidden namespace, got: {stdout}"
    );
}

#[test]
fn test_show_databases_lists_the_two_ce_rows_with_or_without_the_opt_in() {
    // ADR-0830: the listing is CE's exact two rows whatever the preview
    // set — `system_ontologies` is hidden always.
    show_databases_lists_two_rows_from(None);
}

#[test]
fn test_namespace_hidden_name_is_an_unknown_value_with_or_without_the_opt_in() {
    // ADR-0830: the hidden namespace is unknown to `--namespace` — the
    // flag-parse usage error (exit 2, before the store opens), exactly as
    // for a name that never existed, whatever the preview set.
    for envs in PREVIEW_STATES {
        let (status, _stdout, stderr) =
            run_cli(Opts::new(&["--namespace", HIDDEN, "-c", "SHOW DATABASES"]).with_envs(envs));
        assert_eq!(status.code(), Some(2), "stderr: {stderr}");
        assert!(
            stderr.contains(UNKNOWN_HIDDEN),
            "expected the unknown-namespace usage error on stderr, got: {stderr}"
        );
    }
}

#[test]
fn test_use_hidden_namespace_fails_as_unknown_with_or_without_the_opt_in() {
    // ADR-0830: `USE` treats the hidden name as unknown (42N00, a rejected
    // statement: exit 6).
    for envs in PREVIEW_STATES {
        let statement = format!("USE {HIDDEN} MATCH (n) RETURN count(n)");
        let (status, _stdout, stderr) = run_cli(Opts::new(&["-c", &statement]).with_envs(envs));
        assert_eq!(status.code(), Some(6), "stderr: {stderr}");
        assert!(
            stderr
                .trim_end()
                .ends_with(&format!("Graph not found: {HIDDEN}")),
            "expected the unknown-database rejection on stderr, got: {stderr}"
        );
    }
}
