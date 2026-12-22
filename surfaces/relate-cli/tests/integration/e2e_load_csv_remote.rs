//! `--load-csv-remote` (ADR-0723): `LOAD CSV` reads http(s) sources through
//! the CLI's fetcher, and only when asked.
//!
//! Compiled only with the `load-csv-remote` feature: these fetch-behavior
//! tests need it. Every build parses the flag (ADR-0270); the bundle suite
//! pins the build without it (`e2e_bundles`).
#![cfg(feature = "load-csv-remote")]

use std::io::Write;
use std::process::Output;

use relate_test_support::loopback::{spawn_scripted_answers, ScriptedAnswer};

use crate::support;

fn ok(body: &str) -> ScriptedAnswer {
    ScriptedAnswer::new("200 OK", "text/csv", body)
}

fn redirect(location: &'static str) -> ScriptedAnswer {
    ScriptedAnswer::new("302 Found", "text/plain", "").with_header("Location", location)
}

fn status(status_line: &'static str) -> ScriptedAnswer {
    ScriptedAnswer::new(status_line, "text/plain", "")
}

/// `body` gzip-compressed, announced with `Content-Encoding: gzip`.
fn gzipped(body: &[u8]) -> ScriptedAnswer {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(body).unwrap();
    ScriptedAnswer::new("200 OK", "text/csv", encoder.finish().unwrap())
        .with_header("Content-Encoding", "gzip")
}

/// Serve `answers` in order, one per connection, on a loopback port, and
/// return the port. The shared kit's server thread is never joined here: if
/// the CLI never connects (a regression), its accept deadline reaps it.
fn serve(answers: Vec<ScriptedAnswer>) -> u16 {
    let (_server, port) = spawn_scripted_answers(answers);
    port
}

fn run(args: &[&str]) -> Output {
    // Both CSV opt-ins are the ambient scrub's (`ambient_scrub.rs`): the
    // spawned binary inherits neither a host shell's LOAD CSV root nor
    // its byte cap.
    support::cli_command().args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn load_names(url: &str, flag: bool) -> Output {
    let query =
        format!("LOAD CSV WITH HEADERS FROM '{url}' AS row RETURN row.name AS name ORDER BY name");
    if flag {
        run(&["--load-csv-remote", "--json", &query])
    } else {
        run(&["--json", &query])
    }
}

#[test]
fn an_http_source_loads_with_the_flag() {
    let port = serve(vec![ok("name,age\nAda,36\nLin,41\n")]);
    let output = load_names(&format!("http://127.0.0.1:{port}/people.csv"), true);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains("Ada") && stdout.contains("Lin"), "{stdout}");
}

#[test]
fn a_redirect_is_followed() {
    let port = serve(vec![
        redirect("/moved/people.csv"),
        ok("name,age\nAda,36\n"),
    ]);
    let output = load_names(&format!("http://127.0.0.1:{port}/people.csv"), true);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("Ada"));
}

#[test]
fn a_redirect_loop_is_refused() {
    let port = serve((0..12).map(|_| redirect("/again")).collect());
    let output = load_names(&format!("http://127.0.0.1:{port}/loop.csv"), true);
    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("LOAD CSV remote redirect refused"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn without_the_flag_a_url_is_denied_and_the_message_says_why() {
    // Nothing listens here: the denial must come before any request.
    let output = load_names("http://127.0.0.1:9/people.csv", false);
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("LOAD CSV remote sources are not enabled"),
        "{stderr}"
    );
    assert!(!stderr.contains("unreachable"), "{stderr}");
}

#[test]
fn a_non_success_status_is_reported_without_the_url() {
    let port = serve(vec![status("404 Not Found")]);
    let output = load_names(
        &format!("http://127.0.0.1:{port}/private/missing.csv"),
        true,
    );
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("LOAD CSV remote source returned HTTP 404"),
        "{stderr}"
    );
}

#[test]
fn a_source_over_the_byte_limit_is_refused_not_truncated() {
    let big = "x".repeat(relate::DEFAULT_LOAD_CSV_MAX_BYTES as usize + 1);
    let port = serve(vec![ok(&big)]);
    let output = load_names(&format!("http://127.0.0.1:{port}/big.csv"), true);
    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("LOAD CSV file exceeds byte limit"),
        "{}",
        text(&output.stderr)
    );
}

/// The cap binds the decoded body, not the bytes on the wire: a small gzip
/// body that expands past the limit is refused (a decompression bomb), and a
/// small one is decoded, which proves the body really is decoded first.
#[test]
fn a_compressed_body_is_decoded_and_then_capped() {
    let port = serve(vec![gzipped(b"name\nAda\n")]);
    let output = load_names(&format!("http://127.0.0.1:{port}/small.csv.gz"), true);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("Ada"));

    let bomb = vec![b'x'; relate::DEFAULT_LOAD_CSV_MAX_BYTES as usize + 1];
    let port = serve(vec![gzipped(&bomb)]);
    let output = load_names(&format!("http://127.0.0.1:{port}/bomb.csv.gz"), true);
    assert!(!output.status.success());
    assert!(
        text(&output.stderr).contains("LOAD CSV file exceeds byte limit"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn credentials_in_a_url_are_refused_before_any_request() {
    // Nothing listens on this port either: the refusal precedes the request.
    let output = load_names("http://user:hunter2@127.0.0.1:9/people.csv", true);
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("LOAD CSV remote URL must not carry credentials"),
        "{stderr}"
    );
}

#[test]
fn a_url_with_a_space_or_control_character_is_refused_before_any_request() {
    // Nothing listens here; the refusal must come first, and it says what is
    // wrong instead of calling the host unreachable. The control characters
    // arrive as Cypher escapes the lexer decodes (CR LF, tab, NUL), each case
    // free of a space, so only the engine's own control-character check can
    // produce this message: without it the host's URI parser would answer
    // "unreachable" and the case would fail.
    for url in [
        "http://127.0.0.1:9/a b.csv",
        "http://127.0.0.1:9/a\\r\\nX-Injected:1",
        "http://127.0.0.1:9/a\\tb.csv",
        "http://127.0.0.1:9/a\\u0000b.csv",
    ] {
        let output = load_names(url, true);
        assert!(!output.status.success());
        assert!(
            text(&output.stderr).contains("LOAD CSV remote URL is not valid"),
            "{url}: {}",
            text(&output.stderr)
        );
    }
}

#[test]
fn an_unreachable_host_is_reported_generically() {
    // Port 1 refuses connections.
    let output = load_names("http://127.0.0.1:1/people.csv", true);
    assert!(!output.status.success());
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains("LOAD CSV remote source unreachable"),
        "{stderr}"
    );
}

#[test]
fn the_flag_does_not_enable_local_files() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("names.csv"), "Ada\n").unwrap();
    let output = support::cli_command()
        .current_dir(root.path())
        .env_remove("RELATE_LOAD_CSV_DIR")
        .args([
            "--load-csv-remote",
            "LOAD CSV FROM 'names.csv' AS row RETURN row",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("LOAD CSV file unavailable"));
}

#[test]
fn the_canned_evaluation_fixture_is_still_answered_offline() {
    let output = run(&[
        "--load-csv-remote",
        "--json",
        "LOAD CSV FROM 'https://data.neo4j.com/bands/artists.csv' AS row RETURN count(*) AS n",
    ]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("\"n\":3"));
}

/// `serve` has its own argument parser and store options: a query arriving
/// over Bolt, HTTP or MCP can never make the server fetch.
#[cfg(feature = "serve")]
#[test]
fn serve_does_not_accept_the_flag() {
    let output = run(&["serve", "--load-csv-remote"]);
    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("--load-csv-remote"));
}
