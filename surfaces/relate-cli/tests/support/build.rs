//! The workspace-build primitive the e2e kits share: one crate's bin built
//! with `cargo build` and its executable read back from the build's JSON
//! messages — the children a suite installs as packages (the first-party
//! importers, the folder codec fixture).

use std::path::PathBuf;

use serde::Deserialize;

/// Build one workspace crate's bin: `cargo build -p <package> --bin <bin>`
/// with JSON messages, the executable read back from the build's
/// messages by [`artifact_from_messages`]: the child a suite installs as
/// a package (the first-party importers, the folder codec fixture).
pub fn cargo_bin(package: &str, bin: &str) -> PathBuf {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = std::process::Command::new(cargo)
        .arg("build")
        .arg("--package")
        .arg(package)
        .arg("--bin")
        .arg(bin)
        .arg("--message-format=json")
        .output()
        .unwrap_or_else(|e| panic!("failed to run cargo for {package}: {e}"));
    assert!(
        output.status.success(),
        "cargo build -p {package} failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    artifact_from_messages(package, bin, &String::from_utf8_lossy(&output.stdout))
}

/// One `cargo build --message-format=json` record, by its `reason`: the
/// `compiler-artifact` record the scan reads, every other reason one
/// variant it skips.
#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum CargoMessage {
    CompilerArtifact(Artifact),
    #[serde(other)]
    Other,
}

/// A `compiler-artifact` record's fields the scan reads.
#[derive(Deserialize)]
struct Artifact {
    target: ArtifactTarget,
    /// The built executable; absent for a library target.
    executable: Option<PathBuf>,
}

#[derive(Deserialize)]
struct ArtifactTarget {
    name: String,
}

/// The executable path from one `cargo build`'s JSON message lines: the
/// `compiler-artifact` record for the bin (the exact artifact, whatever
/// the target dir's override). A line that does not decode as a cargo
/// record panics naming itself — `--message-format=json` puts only
/// records on stdout, so a malformed line is a broken build — and so
/// does the bin's own artifact record without an executable: a silent
/// skip could miss the artifact and report "no executable" without the
/// cause.
fn artifact_from_messages(package: &str, bin: &str, stdout: &str) -> PathBuf {
    for line in stdout.lines() {
        let message: CargoMessage = serde_json::from_str(line).unwrap_or_else(|error| {
            panic!("cargo build -p {package} printed a malformed JSON line {line:?}: {error}")
        });
        let CargoMessage::CompilerArtifact(artifact) = message else {
            continue;
        };
        if artifact.target.name != bin {
            continue;
        }
        let Some(executable) = artifact.executable else {
            panic!("cargo build -p {package}: the artifact record for {bin} carries no executable: {line}");
        };
        return executable;
    }
    panic!("cargo build -p {package} printed no executable artifact for {bin}");
}

/// [`artifact_from_messages`]'s contract, self-tested beside the kit that
/// owns it (the `support` module's guard-test pattern): the artifact
/// record resolves to the executable path, a malformed line panics
/// naming itself instead of being silently skipped, the bin's record
/// without an executable panics at the record, and a record-less
/// build names the package and bin it scanned for.
#[test]
fn the_cargo_message_scan_resolves_the_artifact_and_refuses_malformed_lines() {
    let messages = concat!(
        "{\"reason\":\"compiler-message\",\"message\":\"note\"}\n",
        "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"other\"},\"executable\":\"/tmp/other\"}\n",
        "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"fixture\"},\"executable\":\"/tmp/fixture\"}\n",
    );
    assert_eq!(
        artifact_from_messages("fixture-pkg", "fixture", messages),
        PathBuf::from("/tmp/fixture"),
        "the bin's own artifact record resolves, other records skipped"
    );

    // The bin's own artifact record without an executable fails at the
    // record, never a fall-through to "no executable artifact".
    let caught = std::panic::catch_unwind(|| {
        artifact_from_messages(
            "fixture-pkg",
            "fixture",
            "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"fixture\"}}\n",
        )
    });
    let payload = caught.expect_err("an executable-less artifact record must panic");
    let panic_text = payload
        .downcast_ref::<String>()
        .expect("the panic payload is a formatted string");
    assert!(
        panic_text.contains("carries no executable"),
        "the panic must name the record: {panic_text}"
    );

    // A non-JSON line is a broken build, not a skipped one: the panic
    // names the line.
    let caught = std::panic::catch_unwind(|| {
        artifact_from_messages("fixture-pkg", "fixture", "note: not json\n")
    });
    let payload = caught.expect_err("a malformed line must panic");
    let panic_text = payload
        .downcast_ref::<String>()
        .expect("the panic payload is a formatted string");
    assert!(
        panic_text.contains("malformed JSON line") && panic_text.contains("note: not json"),
        "the panic must name the offending line: {panic_text}"
    );

    let caught = std::panic::catch_unwind(|| {
        artifact_from_messages(
            "fixture-pkg",
            "fixture",
            "{\"reason\":\"build-finished\",\"success\":true}\n",
        )
    });
    let payload = caught.expect_err("a record-less build must panic");
    let panic_text = payload
        .downcast_ref::<String>()
        .expect("the panic payload is a formatted string");
    assert!(
        panic_text.contains("no executable artifact")
            && panic_text.contains("fixture-pkg")
            && panic_text.contains("fixture"),
        "the panic must name the package and bin: {panic_text}"
    );
}
