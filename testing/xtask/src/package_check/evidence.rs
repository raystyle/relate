//! The build's `--message-format=json` stream, typed: the evidence the
//! verdict reads, the diagnostics a failure prints, and the verdict
//! itself.

use std::path::{Path, PathBuf};

use crate::workspace::Package;

/// The typed facts one patched build's `--message-format=json` stream
/// carries: every compiler artifact's manifest path, and how many of
/// the artifacts were example targets. One evidence channel for the
/// green — no prose, no substring match on cargo's wording.
#[derive(Debug)]
pub(super) struct BuildEvidence {
    /// Every `compiler-artifact` record: its package's manifest and the
    /// files it produced.
    pub(super) artifacts: Vec<Artifact>,
    /// How many artifacts were example targets.
    pub(super) examples: usize,
}

/// One `compiler-artifact` record, as the verdicts read it.
#[derive(Debug)]
pub(super) struct Artifact {
    pub(super) manifest: PathBuf,
    pub(super) files: Vec<PathBuf>,
}

/// One `--message-format=json` line, typed: the artifact records the
/// verdict reads, the diagnostics a failure prints, and the protocol's
/// known non-artifact records. There is no catch-all: a reason cargo
/// does not document is the deserialize error this type promises,
/// never a silent skip.
#[derive(serde::Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum CargoMessage {
    CompilerArtifact {
        manifest_path: PathBuf,
        target: ArtifactTarget,
        filenames: Vec<PathBuf>,
    },
    CompilerMessage {
        message: Diagnostic,
    },
    BuildScriptExecuted,
    BuildFinished,
}

/// The target block of a compiler artifact; only the kinds are read.
#[derive(serde::Deserialize)]
struct ArtifactTarget {
    kind: Vec<TargetKind>,
}

/// A target kind, typed at the wire boundary: the example count never
/// matches cargo's raw strings.
#[derive(serde::Deserialize)]
#[serde(from = "String")]
enum TargetKind {
    Example,
    Other,
}

impl From<String> for TargetKind {
    fn from(kind: String) -> Self {
        if kind == "example" {
            Self::Example
        } else {
            Self::Other
        }
    }
}

/// One compiler diagnostic as cargo renders it, ready to print.
#[derive(serde::Deserialize)]
struct Diagnostic {
    rendered: String,
}

/// One `--message-format=json` line as its typed record. Blank lines
/// never reach here; anything else that does not deserialize is the
/// tool breaking its protocol, refused by name — never skipped.
fn parse_cargo_message(line: &str) -> Result<CargoMessage, String> {
    serde_json::from_str(line).map_err(|e| {
        format!(
            "cargo emitted a line that is not the JSON --message-format=json promises: {e}: {line}"
        )
    })
}

/// The stream's records. The protocol's line shape lives here once:
/// blank lines are skipped, every other line must deserialize. The
/// evidence parser and the failure-diagnostics reader both fold over
/// this — neither re-spells the walk.
fn cargo_records(stdout: &str) -> Result<Vec<CargoMessage>, String> {
    let mut records = Vec::new();
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        records.push(parse_cargo_message(line)?);
    }
    Ok(records)
}

/// The verdict's evidence: every `compiler-artifact` record's manifest,
/// and how many of them were example targets. Records that are not
/// artifacts (build scripts' `build-script-executed`, `compiler-message`,
/// `build-finished`) carry no artifact evidence and are skipped.
pub(super) fn parse_build_evidence(stdout: &str) -> Result<BuildEvidence, String> {
    let mut artifacts = Vec::new();
    let mut examples = 0;
    for record in cargo_records(stdout)? {
        let CargoMessage::CompilerArtifact {
            manifest_path,
            target,
            filenames,
        } = record
        else {
            continue;
        };
        if target
            .kind
            .iter()
            .any(|kind| matches!(kind, TargetKind::Example))
        {
            examples += 1;
        }
        artifacts.push(Artifact {
            manifest: manifest_path,
            files: filenames,
        });
    }
    Ok(BuildEvidence {
        artifacts,
        examples,
    })
}

/// The rendered compiler diagnostics a *failed* build's JSON stream
/// carries — the half cargo writes to stdout, where stderr holds only
/// its summary. Strict on the protocol, like the evidence parser: an
/// unreadable stream is an error the caller annotates onto the build
/// failure, never silently swallowed.
pub(super) fn build_diagnostics(stdout: &[u8]) -> Result<Vec<String>, String> {
    let stdout = std::str::from_utf8(stdout)
        .map_err(|e| format!("the failed build's JSON stream is not valid UTF-8: {e}"))?;
    let mut diagnostics = Vec::new();
    for record in cargo_records(stdout)? {
        if let CargoMessage::CompilerMessage { message } = record {
            diagnostics.push(message.rendered);
        }
    }
    Ok(diagnostics)
}

/// The verdict: every patched source must have been compiled from the
/// workspace. Each closure member's workspace manifest — and the
/// extracted facade's own — must be among the artifacts' manifest paths;
/// a `[patch.crates-io]` entry cargo did not apply compiles its crate
/// from the registry cache instead, and that path (or the missing
/// artifact) is the failure named here.
pub(super) fn verify_workspace_sources(
    evidence: &BuildEvidence,
    root: &Path,
    closure: &[&Package],
    facade_manifest: &Path,
) -> Result<(), String> {
    let mut wanted: Vec<PathBuf> = closure
        .iter()
        .map(|package| workspace_manifest(root, package))
        .collect();
    wanted.push(facade_manifest.to_path_buf());
    for manifest in &wanted {
        if !evidence.artifacts.iter().any(|a| &a.manifest == manifest) {
            return Err(format!(
                "the patched build did not compile {} from the workspace — a [patch.crates-io] entry went unused and the crate came from the registry, or was not compiled at all",
                manifest.display()
            ));
        }
    }
    Ok(())
}

/// A workspace member's manifest path: the one spelling both verdicts
/// look the member's artifacts up by.
fn workspace_manifest(root: &Path, package: &Package) -> PathBuf {
    root.join(&package.dir).join("Cargo.toml")
}

/// The witness verdict (ADR-0983): the built `relate-core` rlib must not
/// carry the marker. `relate-core` absent from the closure, no rlib among
/// its artifacts, or an unreadable one is a failure, never a pass; the
/// scan itself is the one `check-invariants --artifact` runs.
pub(super) fn verify_no_witness(
    evidence: &BuildEvidence,
    root: &Path,
    closure: &[&Package],
) -> Result<(), WitnessError> {
    let core = closure
        .iter()
        .find(|package| package.name == "relate-core")
        .ok_or(WitnessError::NoCore)?;
    let manifest = workspace_manifest(root, core);
    let rlibs: Vec<PathBuf> = evidence
        .artifacts
        .iter()
        .filter(|artifact| artifact.manifest == manifest)
        .flat_map(|artifact| &artifact.files)
        .filter(|file| file.extension().is_some_and(|ext| ext == "rlib"))
        .cloned()
        .collect();
    if rlibs.is_empty() {
        return Err(WitnessError::NoRlib(manifest));
    }
    let violations = crate::invariants::scan_files(&rlibs).map_err(WitnessError::Unreadable)?;
    if violations.is_empty() {
        Ok(())
    } else {
        Err(WitnessError::Carries(violations))
    }
}

/// Why the witness verdict is not a pass: the one place each outcome is
/// named, so the caller classifies them without reading text.
#[derive(Debug)]
pub(super) enum WitnessError {
    /// `relate-core` is not in the resolved closure.
    NoCore,
    /// The build produced no `.rlib` for the package at this manifest.
    NoRlib(PathBuf),
    /// A built rlib could not be read.
    Unreadable(String),
    /// Violation lines: rlibs that carry the marker.
    Carries(Vec<String>),
}

impl WitnessError {
    /// The verdict class of each outcome: the check could not run
    /// (tooling), or the package failed it (a finding). One exhaustive
    /// match, so a new variant must pick its class.
    pub(super) fn outcome(&self) -> crate::Outcome {
        match self {
            Self::NoCore | Self::Unreadable(_) => crate::Outcome::Error,
            Self::NoRlib(_) | Self::Carries(_) => crate::Outcome::Findings,
        }
    }
}

impl std::fmt::Display for WitnessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCore => write!(
                f,
                "relate-core is not in the resolved closure: the witness scan has nothing to read"
            ),
            Self::NoRlib(manifest) => write!(
                f,
                "the build produced no .rlib for {}: the witness scan has nothing to read",
                manifest.display()
            ),
            Self::Unreadable(why) => f.write_str(why),
            Self::Carries(found) => f.write_str(&found.join("\n")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package_check::fixtures::{
        artifact_record, member_manifest, root, verification_closure, verification_evidence,
        FACADE_MANIFEST,
    };

    #[test]
    fn build_evidence_collects_artifacts_counts_examples_and_skips_non_artifacts() {
        let stdout = format!(
            "{}\n\
             {}\n\
             {}\n\
             {}\n\
             {}\n\
             {}\n",
            serde_json::json!({
                "reason": "compiler-message",
                "message": { "rendered": "a warning" },
            }),
            "",
            artifact_record(&member_manifest("relate/relate-core"), "lib"),
            artifact_record(FACADE_MANIFEST, "example"),
            serde_json::json!({ "reason": "build-script-executed", "package_id": "x", "env": [] }),
            serde_json::json!({ "reason": "build-finished", "success": true }),
        );
        let evidence = parse_build_evidence(&stdout).unwrap();
        assert_eq!(evidence.artifacts.len(), 2);
        assert!(evidence
            .artifacts
            .iter()
            .any(|a| a.manifest == Path::new(FACADE_MANIFEST)));
        assert_eq!(evidence.examples, 1);
    }

    #[test]
    fn a_non_json_line_is_refused_never_skipped() {
        let stdout = format!(
            "   Compiling relate v1.0.0\n{}\n",
            artifact_record(&member_manifest("relate/relate"), "lib")
        );
        let error = parse_build_evidence(&stdout).unwrap_err();
        assert!(error.contains("not the JSON"), "{error}");
    }

    #[test]
    fn an_unknown_reason_is_refused_not_folded() {
        let stdout = "{\"reason\":\"future-cargo-record\"}\n";
        let error = parse_build_evidence(stdout).unwrap_err();
        assert!(error.contains("unknown variant"), "{error}");
    }

    #[test]
    fn build_diagnostics_carry_the_rendered_compiler_messages() {
        let stdout = format!(
            "{}\n{}\n",
            serde_json::json!({
                "reason": "compiler-message",
                "message": { "rendered": "error[E0425]: cannot find value `x`" },
            }),
            serde_json::json!({ "reason": "build-finished", "success": false }),
        );
        assert_eq!(
            build_diagnostics(stdout.as_bytes()).unwrap(),
            ["error[E0425]: cannot find value `x`"]
        );
        let error = build_diagnostics(b"not the json protocol\n").unwrap_err();
        assert!(error.contains("not the JSON"), "{error}");
    }

    #[test]
    fn every_workspace_source_present_passes_and_carries_the_example_count() {
        let packages = verification_closure();
        let evidence = verification_evidence(
            &packages,
            ("relate-model", &member_manifest("relate/relate-model")),
        );
        let closure: Vec<&Package> = packages.iter().collect();
        verify_workspace_sources(&evidence, root(), &closure, Path::new(FACADE_MANIFEST)).unwrap();
        assert_eq!(evidence.examples, 24);
    }

    #[test]
    fn a_source_compiled_from_the_registry_fails_by_name() {
        // relate-model fell back: no artifact carries its workspace
        // manifest (its record names the registry cache instead).
        let packages = verification_closure();
        let evidence = verification_evidence(
            &packages,
            (
                "relate-model",
                "/.cargo/registry/src/relate-model-1.0.0/Cargo.toml",
            ),
        );
        let closure: Vec<&Package> = packages.iter().collect();
        let error =
            verify_workspace_sources(&evidence, root(), &closure, Path::new(FACADE_MANIFEST))
                .unwrap_err();
        assert!(
            error.contains("relate-model") && error.contains("registry"),
            "{error}"
        );
    }

    fn core_evidence(root: &Path, files: Vec<PathBuf>) -> (Vec<Package>, BuildEvidence) {
        let packages = verification_closure();
        let core = packages.iter().find(|p| p.name == "relate-core").unwrap();
        let evidence = BuildEvidence {
            artifacts: vec![Artifact {
                manifest: workspace_manifest(root, core),
                files,
            }],
            examples: 0,
        };
        (packages, evidence)
    }

    #[test]
    fn a_clean_core_rlib_passes_and_only_rlibs_are_read() {
        let dir = crate::scratch_dir().unwrap();
        let clean = dir.path().join("libcore.rlib");
        std::fs::write(&clean, b"no marker").unwrap();
        // A non-rlib output is never opened: this path does not exist.
        let (packages, evidence) =
            core_evidence(root(), vec![clean, "/nowhere/libcore.rmeta".into()]);
        let closure: Vec<&Package> = packages.iter().collect();
        verify_no_witness(&evidence, root(), &closure).unwrap();
    }

    #[test]
    fn a_core_rlib_carrying_the_witness_fails() {
        let dir = crate::scratch_dir().unwrap();
        let dirty = dir.path().join("libcore.rlib");
        std::fs::write(&dirty, crate::invariants::MARKER).unwrap();
        let (packages, evidence) = core_evidence(root(), vec![dirty]);
        let closure: Vec<&Package> = packages.iter().collect();
        let error = verify_no_witness(&evidence, root(), &closure).unwrap_err();
        assert!(
            matches!(&error, WitnessError::Carries(found) if found.len() == 1 && found[0].contains("libcore.rlib")),
            "{error}"
        );
    }

    #[test]
    fn no_rlib_an_unreadable_rlib_or_no_core_is_an_error_not_a_pass() {
        let (packages, evidence) = core_evidence(root(), Vec::new());
        let closure: Vec<&Package> = packages.iter().collect();
        let error = verify_no_witness(&evidence, root(), &closure).unwrap_err();
        assert!(matches!(error, WitnessError::NoRlib(_)), "{error}");
        assert!(matches!(error.outcome(), crate::Outcome::Findings));
        let (packages, evidence) = core_evidence(root(), vec!["/nowhere/a.rlib".into()]);
        let closure: Vec<&Package> = packages.iter().collect();
        let unreadable = verify_no_witness(&evidence, root(), &closure).unwrap_err();
        assert!(
            matches!(unreadable, WitnessError::Unreadable(_)),
            "{unreadable}"
        );
        let error = verify_no_witness(&evidence, root(), &[]).unwrap_err();
        assert!(matches!(error, WitnessError::NoCore), "{error}");
    }
}
