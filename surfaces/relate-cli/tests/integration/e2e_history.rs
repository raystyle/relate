//! End-to-end tests for the `.history` command and `--history` outside the
//! interactive shell (ADR-0945): a piped or `-c` run keeps no history, so
//! the listing is empty and no file is written. The interactive half runs
//! under a PTY in `e2e_repl.rs`.

use crate::support;

use support::{run_cli, CliRunOptions as Opts};

#[test]
fn test_piped_history_prints_nothing_and_succeeds() {
    let (status, stdout, stderr) = run_cli(
        Opts::new(&["query"]).with_stdin(b"RETURN 1 AS a;\n.history\n.history 3\n.history a\n"),
    );
    assert!(status.success(), "stderr: {stderr}");
    assert!(stdout.contains('1'), "the statement ran: {stdout}");
    assert!(
        !stdout.contains("RETURN 1 AS a"),
        "a piped run keeps no history: {stdout}"
    );
}

#[test]
fn test_one_shot_history_prints_nothing_and_succeeds() {
    let (status, stdout, stderr) = run_cli(Opts::new(&["-c", ".history"]));
    assert!(status.success(), "stderr: {stderr}");
    assert_eq!(stdout.trim(), "", "stdout: {stdout}");
}

#[test]
fn test_history_clear_succeeds_in_a_piped_run() {
    let (status, _stdout, stderr) = run_cli(Opts::new(&["-c", ".history clear"]));
    assert!(status.success(), "stderr: {stderr}");
}

#[test]
fn test_a_zero_or_oversized_count_is_a_usage_error() {
    for bad in [".history 0", ".history 99999999999999999999999"] {
        let (status, stdout, stderr) = run_cli(Opts::new(&["-c", bad]));
        assert_eq!(status.code(), Some(1), "{bad}: {stderr}");
        assert!(
            stderr.contains("Usage: .history [N] [TEXT] | .history clear"),
            "{bad}: {stderr}"
        );
        assert_eq!(stdout.trim(), "", "{bad}: {stdout}");
    }
}

#[test]
fn test_a_piped_run_writes_no_history_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("history");
    let (status, _stdout, stderr) = run_cli(
        Opts::new(&["query", "--history", file.to_str().unwrap()]).with_stdin(b"RETURN 1;\n"),
    );
    assert!(status.success(), "stderr: {stderr}");
    assert!(!file.exists(), "a piped run must not create the file");
}

#[test]
fn test_a_piped_run_writes_nothing_under_home() {
    let home = tempfile::tempdir().unwrap();
    let (status, _stdout, stderr) = run_cli(
        Opts::new(&["query"])
            .in_home(home.path())
            .with_stdin(b"RETURN 1;\n"),
    );
    assert!(status.success(), "stderr: {stderr}");
    assert!(
        !home.path().join(".relate").exists(),
        "a piped run must not create $HOME/.relate"
    );
}

#[test]
fn test_history_flag_takes_a_value() {
    let (status, _stdout, stderr) = run_cli(Opts::new(&["--history"]));
    assert_eq!(status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains("--history"), "stderr: {stderr}");
}

#[test]
fn test_history_flag_accepts_each_form() {
    for value in ["in-memory", "disable", "some/file"] {
        let (status, _stdout, stderr) = run_cli(Opts::new(&["--history", value, "-c", "RETURN 1"]));
        assert!(status.success(), "{value}: {stderr}");
    }
}
