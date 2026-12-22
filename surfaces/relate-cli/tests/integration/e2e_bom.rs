//! End-to-end tests for a leading UTF-8 byte-order mark on script input
//! (REL8-3054): Windows PowerShell prepends one when piping a script
//! (`printf '\xEF\xBB\xBFRETURN 1' | relate query`), so a single leading
//! U+FEFF is stripped before parsing; a U+FEFF anywhere else is still an
//! invalid-unicode syntax error.

use crate::support;

use support::{run_cli, CliRunOptions as Opts};

#[test]
fn test_pipe_leading_bom_is_stripped() {
    // REL8-3054 acceptance: the BOM-prefixed script runs as if unprefixed.
    let (status, stdout, stderr) =
        run_cli(Opts::new(&["query"]).with_stdin(b"\xEF\xBB\xBFRETURN 1"));
    assert!(status.success(), "BOM-prefixed script failed: {stderr}");
    assert!(stdout.contains('1'), "expected 1 in output, got: {stdout}");
}

#[test]
fn test_pipe_leading_bom_before_a_dot_command() {
    // A BOM in front of a leading dot-command must not hide the command.
    let script = b"\xEF\xBB\xBF.timer on\nRETURN 1 AS x;\n";
    let (status, stdout, stderr) = run_cli(Opts::new(&["query"]).with_stdin(script));
    assert!(status.success(), "BOM + .timer failed: {stderr}");
    assert!(
        stdout.contains("Timer: on"),
        "expected the toggle line, got: {stdout}"
    );
}

#[test]
fn test_pipe_bom_elsewhere_is_still_a_syntax_error() {
    // Only a *leading* BOM is decoration: anywhere else the parser rejects
    // it as an invalid unicode character, and batch fail-fast stops the run
    // (exit 6, ADR-0194) before the later statement executes.
    let script = "RETURN \u{FEFF}1 AS a;\nRETURN 111 AS ok;".as_bytes();
    let (status, stdout, stderr) = run_cli(Opts::new(&["query"]).with_stdin(script));
    assert_eq!(
        status.code(),
        Some(6),
        "a BOM mid-statement must fail the batch, stderr: {stderr}"
    );
    assert!(
        stderr.contains("invalid unicode character"),
        "expected an invalid-unicode rejection, got: {stderr}"
    );
    assert!(
        !stdout.contains("111"),
        "bail must stop before the later RETURN, got: {stdout}"
    );
}
