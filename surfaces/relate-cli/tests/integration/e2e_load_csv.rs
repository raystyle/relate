//! The documented CLI opt-in is passed through to the engine (ADR-0081).

use std::process::Output;

use crate::support;

/// The one run shape: the ambient scrub (`support::cli_command`) clears
/// both CSV variables, then whichever `Some` the case names is set — the
/// root through `RELATE_LOAD_CSV_DIR`, the cap through
/// `RELATE_LOAD_CSV_MAX_BYTES` (the spelling the serve surfaces and
/// embedders share, the engine's own fallback).
fn run(args: &[&str], env_root: Option<&str>, env_cap: Option<&str>) -> Output {
    let mut cmd = support::cli_command();
    cmd.args(args);
    if let Some(root) = env_root {
        cmd.env("RELATE_LOAD_CSV_DIR", root);
    }
    if let Some(cap) = env_cap {
        cmd.env("RELATE_LOAD_CSV_MAX_BYTES", cap);
    }
    cmd.output().unwrap()
}

#[test]
fn load_csv_opt_in_default_denial_and_flag_precedence() {
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("names.csv"), "Ada\n").unwrap();
    std::fs::write(other.path().join("names.csv"), "Lin\n").unwrap();
    let root = root.path().to_str().unwrap();
    let other = other.path().to_str().unwrap();
    let query = "LOAD CSV FROM 'names.csv' AS row RETURN row[0] AS name";

    let denied = run(&[query], None, None);
    assert!(!denied.status.success());
    let denied_text = String::from_utf8_lossy(&denied.stderr);
    assert!(denied_text.contains("LOAD CSV file unavailable"));
    assert!(
        denied_text.contains("--load-csv-dir DIR") && denied_text.contains("RELATE_LOAD_CSV_DIR"),
        "{denied_text}"
    );

    let env = run(&[query], Some(root), None);
    assert!(
        env.status.success(),
        "{}",
        String::from_utf8_lossy(&env.stderr)
    );
    assert!(String::from_utf8_lossy(&env.stdout).contains("Ada"));

    let flag = run(&["--load-csv-dir", other, query], Some(root), None);
    assert!(
        flag.status.success(),
        "{}",
        String::from_utf8_lossy(&flag.stderr)
    );
    let stdout = String::from_utf8_lossy(&flag.stdout);
    assert!(stdout.contains("Lin"));
    assert!(!stdout.contains("Ada"));

    let unknown = run(&["-load-csv-dir", root, query], None, None);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown flag"));

    let missing_value = run(&["--load-csv-dir"], None, None);
    assert_eq!(missing_value.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing_value.stderr).contains("requires a path"));

    let help = run(&["--help"], None, None);
    assert!(String::from_utf8_lossy(&help.stdout).contains("--load-csv-dir PATH"));
}

#[test]
fn load_csv_file_url_of_an_in_root_file_is_accepted() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("names.csv");
    std::fs::write(&path, "Ada\n").unwrap();
    let root = root.path().to_str().unwrap();
    // file:/// + an absolute path is the documented local URL spelling.
    let path = path.to_str().unwrap().replace('\\', "/");
    let absolute = format!("file:///{}", path.trim_start_matches('/'));
    let mut urls = vec![absolute];
    // A `file:///name.csv` URL reads a path relative to the policy root, so it
    // names the same file as the bare `names.csv` spelling. Windows file URLs
    // stay drive-rooted, so this Unix spelling is not accepted there.
    #[cfg(not(windows))]
    urls.push("file:///names.csv".to_owned());
    for url in urls {
        let query = format!("LOAD CSV FROM '{url}' AS row RETURN row[0] AS name");
        let output = run(&["--load-csv-dir", root, &query], None, None);
        assert!(
            output.status.success(),
            "{url}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Ada"),
            "{url}"
        );
    }
}

#[test]
fn load_csv_default_byte_limit_rejects_one_extra_byte_without_leaking_paths() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("too_large.csv"),
        vec![b'x'; relate::DEFAULT_LOAD_CSV_MAX_BYTES as usize + 1],
    )
    .unwrap();
    let root_path = root.path().to_str().unwrap();
    let output = run(
        &[
            "--load-csv-dir",
            root_path,
            "LOAD CSV FROM 'too_large.csv' AS row RETURN row",
        ],
        None,
        None,
    );
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    // ADR-0081's sentence stays the prefix; the suffix names the configured
    // cap and both raise-spellings, so the operator can act on the message.
    assert!(
        error.contains("LOAD CSV file exceeds byte limit"),
        "{error}"
    );
    assert!(
        error.contains("the per-file cap is 8 MiB (8388608 bytes)"),
        "{error}"
    );
    assert!(error.contains("--load-csv-max-bytes"), "{error}");
    assert!(error.contains("RELATE_LOAD_CSV_MAX_BYTES"), "{error}");
    assert!(!error.contains(root_path), "{error}");
    assert!(!error.contains("too_large.csv"), "{error}");
}

/// The one fixture for the cap tests: a CSV root holding `big.csv`, one
/// byte over the 8 MiB default (the exported constant, never re-spelled),
/// kept alive by the returned `TempDir`.
fn big_csv_root() -> (tempfile::TempDir, String) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("big.csv"),
        vec![b'x'; relate::DEFAULT_LOAD_CSV_MAX_BYTES as usize + 1],
    )
    .unwrap();
    let path = root.path().to_str().unwrap().to_string();
    (root, path)
}

/// ADR-0081's cap is configurable from the CLI: the flag lifts the
/// default, and `--help` carries the row.
#[test]
fn load_csv_max_bytes_flag_raises_the_default_cap() {
    let (_root, root_path) = big_csv_root();
    let query = "LOAD CSV FROM 'big.csv' AS row RETURN row[0] AS first";
    let raised = run(
        &[
            "--load-csv-dir",
            &root_path,
            "--load-csv-max-bytes",
            "9mib",
            query,
        ],
        None,
        None,
    );
    assert!(
        raised.status.success(),
        "{}",
        String::from_utf8_lossy(&raised.stderr)
    );
    assert!(String::from_utf8_lossy(&raised.stdout).contains("x"));

    let help = run(&["--help"], None, None);
    assert!(String::from_utf8_lossy(&help.stdout).contains("--load-csv-max-bytes SIZE"));
}

/// The environment spelling raises the cap too — the engine's own
/// fallback, so serve surfaces and embedders share it with the CLI — a
/// bad value fails the open naming itself, and a decided flag never
/// reads the variable.
#[test]
fn load_csv_max_bytes_environment_raises_and_a_bad_value_fails_open() {
    let (_root, root_path) = big_csv_root();
    let query = "LOAD CSV FROM 'big.csv' AS row RETURN row[0] AS first";

    let env = run(
        &["--load-csv-dir", &root_path, query],
        None,
        Some(
            (relate::DEFAULT_LOAD_CSV_MAX_BYTES + 1)
                .to_string()
                .as_str(),
        ),
    );
    assert!(
        env.status.success(),
        "{}",
        String::from_utf8_lossy(&env.stderr)
    );

    // Without a flag, a bad variable fails the open naming itself.
    let bad_env = run(
        &["--load-csv-dir", &root_path, query],
        None,
        Some("not a size"),
    );
    assert!(!bad_env.status.success());
    let error = String::from_utf8_lossy(&bad_env.stderr);
    assert!(
        error.contains("invalid RELATE_LOAD_CSV_MAX_BYTES:"),
        "{error}"
    );

    // The flag wins: a decided flag never reads the variable, so a bad
    // value beside it cannot fail the run.
    let flag_wins = run(
        &[
            "--load-csv-dir",
            &root_path,
            "--load-csv-max-bytes",
            "9mib",
            query,
        ],
        None,
        Some("not a size"),
    );
    assert!(
        flag_wins.status.success(),
        "{}",
        String::from_utf8_lossy(&flag_wins.stderr)
    );
}

/// A raised cap's refusal names the raised value, not the default.
#[test]
fn a_raised_cap_refusal_names_the_raised_value() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("over.csv"), vec![b'x'; 11]).unwrap();
    let root_path = root.path().to_str().unwrap();
    let over = run(
        &[
            "--load-csv-dir",
            root_path,
            "--load-csv-max-bytes",
            "10",
            "LOAD CSV FROM 'over.csv' AS row RETURN row[0]",
        ],
        None,
        None,
    );
    assert!(!over.status.success());
    assert!(
        String::from_utf8_lossy(&over.stderr).contains("the per-file cap is 10 bytes"),
        "{}",
        String::from_utf8_lossy(&over.stderr)
    );
}

/// A bad SIZE is a usage error (exit 2) naming the flag — zero by the
/// grammar's positive rule, an over-ceiling value by the range rule, a
/// non-SIZE by the grammar.
#[test]
fn bad_load_csv_max_bytes_values_are_usage_errors() {
    let (_root, root_path) = big_csv_root();
    let cases = [
        ("0", "invalid --load-csv-max-bytes: must be positive"),
        (
            "128mib",
            "invalid --load-csv-max-bytes: must be between 1 and 67108864 bytes (64 MiB)",
        ),
        ("not a size", "invalid --load-csv-max-bytes:"),
    ];
    for (bad, expected) in cases {
        let output = run(
            &[
                "--load-csv-dir",
                &root_path,
                "--load-csv-max-bytes",
                bad,
                "RETURN 1",
            ],
            None,
            None,
        );
        assert_eq!(output.status.code(), Some(2), "{bad}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{bad}: {error}");
    }
}

#[test]
fn load_csv_dir_env_blank_is_unset() {
    // A blank variable is unset like every other value variable: the open
    // succeeds and local files stay denied.
    for blank in ["", "   "] {
        let out = run(&["RETURN 1 AS n"], Some(blank), None);
        assert!(
            out.status.success(),
            "{blank:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
