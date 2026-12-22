//! Pre-verb riders on lifecycle verbs (ADR-0306 §6, REL8-2959, REL8-1207):
//! the flags a command line can carry before the verb — here the snapshot
//! format and the access flag — are refused or redirected with exit 2 at
//! parse, never silently dropped. Split from `e2e_flags.rs` to keep the
//! flag-parsing suite well under the repo's 1k-line budget.

use std::path::Path;

use crate::support;

use support::{run_cli, seed_database, tempdir, CliRunOptions as Opts};

/// The suite's one scaffold: the riders `before` the verb and the verb's
/// own `tail`, run in `home`, pinned to exit 2 and the refusal message, at
/// parse (no connection, no destination, nothing on stdout).
fn refused_rider_in(home: &Path, before: &[&str], tail: &[&str], message: &str) {
    let mut args = before.to_vec();
    args.extend_from_slice(tail);
    let (status, stdout, stderr) = run_cli(Opts::new(&args).in_home(home));
    assert_eq!(status.code(), Some(2), "{args:?}: {stderr}");
    assert!(stdout.is_empty(), "{args:?}: nothing on stdout: {stdout}");
    assert!(
        stderr.contains(message),
        "{args:?}: expected {message:?}, got: {stderr}"
    );
}

/// [`refused_rider_in`] in a fresh, empty home.
fn refused_rider(before: &[&str], tail: &[&str], message: &str) {
    refused_rider_in(tempdir().path(), before, tail, message);
}

/// REL8-1207: a pre-verb `--snapshot-format` configures the statement
/// session's open of an empty store, so every lifecycle verb that refuses
/// riders refuses it too — `clone` used to exit 0 and keep the source
/// codec. [`refused_rider`] with that flag riding before the verb.
fn refused_format_rider(extra: &[&str], tail: &[&str], message: &str) {
    let mut before = vec!["--snapshot-format", "json"];
    before.extend_from_slice(extra);
    refused_rider(&before, tail, message);
}

/// The ticket's own repro: the clone destination is not created and the
/// refusal names the verb's own spelling of the destination codec.
#[test]
fn test_a_preverb_snapshot_format_before_clone_is_a_redirect_not_a_dropped_flag() {
    let home = tempdir();
    let src = home.path().join("a");
    seed_database(home.path(), &src, &[], "CREATE (:A)");
    let dest = home.path().join("b");
    refused_rider_in(
        home.path(),
        &["--snapshot-format", "json"],
        &["clone", src.to_str().unwrap(), dest.to_str().unwrap()],
        "clone does not take --snapshot-format before the verb \
         (try: relate clone --to-snapshot-format F SOURCE DEST)",
    );
    assert!(!dest.exists(), "the refusal fires before the destination");
}

#[cfg(feature = "info")]
#[test]
fn test_a_preverb_snapshot_format_before_info_is_refused() {
    refused_format_rider(&[], &["info"], "info does not take --snapshot-format");
}

#[cfg(feature = "push")]
#[test]
fn test_a_preverb_snapshot_format_before_push_is_refused() {
    refused_format_rider(
        &[],
        &["push", "-d", "./a", "--to", "bolt://127.0.0.1:1"],
        "push does not take --snapshot-format",
    );
}

#[cfg(feature = "pull")]
#[test]
fn test_a_preverb_snapshot_format_before_pull_is_refused() {
    refused_format_rider(
        &[],
        &[
            "pull",
            "--from",
            "n.env",
            "--query",
            "MATCH (n) RETURN n",
            "-d",
            "./a",
        ],
        "pull does not take --snapshot-format",
    );
}

#[cfg(feature = "serve")]
#[test]
fn test_a_preverb_snapshot_format_before_serve_names_the_post_verb_spelling() {
    refused_format_rider(
        &[],
        &["serve", "--database", "./a"],
        "serve does not take --snapshot-format before the verb \
         (try: relate serve --database PATH --snapshot-format F)",
    );
}

/// The ordered walk (REL8-2959's, extended): the access fence answers
/// before the format flag, the store redirect before it too.
#[test]
fn test_the_access_fence_answers_before_a_preverb_snapshot_format() {
    refused_format_rider(
        &["--read-only"],
        &["clone", "a", "b"],
        "clone cannot be combined with a query or an access flag (--read-only)",
    );
}

/// The flag keeps its meaning on the statement session — the refusal is
/// the lifecycle verbs', not the flag's.
#[test]
fn test_the_snapshot_format_flag_still_takes_effect_on_a_statement_session() {
    let home = tempdir();
    let db = home.path().join("db");
    let (status, _stdout, stderr) = run_cli(
        Opts::new(&[
            "--snapshot-format",
            "json",
            "query",
            "-d",
            db.to_str().unwrap(),
            "-c",
            "CREATE (:A)",
        ])
        .in_home(home.path()),
    );
    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(db.join("graph.json").exists(), "the store is JSON");
}

/// REL8-1207's second symptom, already fixed by REL8-2959 and pinned
/// here: a pre-verb `--read-only` before `push` is a usage error, never a
/// silently-dropped fence on a verb that opens its source.
#[cfg(feature = "push")]
#[test]
fn test_a_preverb_read_only_before_push_is_a_usage_error() {
    refused_rider(
        &["--read-only"],
        &["push", "-d", "./a", "--to", "bolt://127.0.0.1:1"],
        "push cannot be combined with a query or an access flag (--read-only)",
    );
}

/// A pre-verb `-d`/`--database` before a storeless verb is refused: the
/// verb takes no store flag, and the sighting used to be dropped with
/// exit 0 (`clone` ran anyway). The destination is not created.
#[test]
fn test_a_preverb_database_before_clone_is_refused_and_clones_nothing() {
    let home = tempdir();
    let src = home.path().join("a");
    seed_database(home.path(), &src, &[], "CREATE (:A)");
    let dest = home.path().join("b");
    refused_rider_in(
        home.path(),
        &["-d", "x"],
        &["clone", src.to_str().unwrap(), dest.to_str().unwrap()],
        "Error: clone takes no --database flag",
    );
    assert!(!dest.exists(), "the refused clone must not run");
}

#[cfg(feature = "extensions")]
#[test]
fn test_a_preverb_database_before_extension_is_refused() {
    refused_rider(
        &["-d", "x"],
        &["extension", "list"],
        "Error: extension takes no --database flag",
    );
}

#[cfg(feature = "agent-context")]
#[test]
fn test_a_preverb_database_before_agent_context_is_refused() {
    refused_rider(
        &["-d", "x"],
        &["agent-context"],
        "Error: agent-context takes no --database flag",
    );
}
