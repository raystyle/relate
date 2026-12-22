//! End-to-end tests for the `:` spelling of the shell commands (ADR-0946):
//! a cypher-shell style script runs unchanged, a colon line is its dot twin,
//! an unsupported cypher-shell command fails loudly, and a `:begin` …
//! `:commit` block is one transaction across a failing run and its retry.

use crate::support;

use support::{node_count, run_script as run, tempdir};

#[test]
fn a_colon_line_is_its_dot_twin_with_or_without_a_semicolon() {
    let colon = [":param {a: 1}", ":param", ":params;", ":timer on;"];
    let dot = colon.map(|line| line.replacen(':', ".", 1));
    let (code, colon_out, stderr) = run(&colon.join("\n"), &[]);
    assert_eq!(code, Some(0), "{stderr}");
    let (code, dot_out, stderr) = run(&dot.join("\n"), &[]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(colon_out, dot_out);
    assert!(
        colon_out.starts_with("{a: 1}\n{a: 1}\nTimer: on"),
        "{colon_out}"
    );
}

#[test]
fn exit_and_help_have_colon_spellings() {
    let (code, stdout, stderr) = run(":help\n:exit\nRETURN 1;\n", &[]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains(".begin / .commit"), "{stdout}");
    assert!(!stdout.contains("\"1\""), ":exit stops the run: {stdout}");
}

#[test]
fn an_unsupported_command_names_itself_and_stops_the_run() {
    // The table itself is covered once by the unit test that iterates it;
    // two names prove the end-to-end shape.
    for name in [":use", ":sysinfo"] {
        let (code, stdout, stderr) = run(&format!("{name} x\nRETURN 1 AS later;\n"), &[]);
        assert_eq!(code, Some(1), "{name}: {stderr}");
        assert!(stderr.contains(&format!("{name}: ")), "{name}: {stderr}");
        assert!(
            !stdout.contains("later"),
            "{name} must stop the run: {stdout}"
        );
    }
}

#[test]
fn an_unknown_colon_command_keeps_its_colon_spelling() {
    let (code, _, stderr) = run(":frobnicate\n", &[]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("unknown command :frobnicate"), "{stderr}");
}

#[test]
fn a_cypher_shell_file_is_one_transaction_and_a_failed_run_is_safe_to_retry() {
    let dir = tempdir();
    let db = dir.path().join("store");
    let db_arg = db.to_str().unwrap();

    let block = [":begin", "MERGE (:T {id: 1});", "MERGE (:T {id: 2});"];
    let failing = [&block[..], &["RETURN 1 / 0 AS boom;", ":commit"]]
        .concat()
        .join("\n");
    let fixed = [&block[..], &[":commit"]].concat().join("\n");

    // The failure rolls the whole block back, and a retry of the same file
    // fails the same way with the store still untouched.
    for _ in 0..2 {
        let (code, _, stderr) = run(&failing, &["-d", db_arg]);
        assert_ne!(code, Some(0), "{stderr}");
        assert_eq!(node_count(&db), 0, "nothing may be committed");
    }

    // The fixed file commits as a unit, and re-running it is a no-op.
    for _ in 0..2 {
        let (code, _, stderr) = run(&fixed, &["-d", db_arg]);
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(node_count(&db), 2);
    }
}
