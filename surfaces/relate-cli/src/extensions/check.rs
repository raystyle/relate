//! `relate extension check <dir>`: the six-stage package check
//! (ADR-0429 §6's load refusals, ADR-0430 §5's exit split, ADR-0447's mount
//! handshake) — the diagnostic an author runs before installing.
//!
//! The stages run in the mount's own order and each prints one line:
//!
//! 1. `manifest` — the package directory loads: `extension.json` present
//!    and strictly decoded, the executable inside the package directory,
//!    the mount name not a reserved command word, and the manifest a
//!    grammar the mount accepts (the protocol this host serves, no
//!    duplicate or store-shadowing flag names). Every refusal is the
//!    registry's or the `run` grammar's own text, rendered verbatim.
//! 2. `executable` — the declared file exists, is a regular file, and
//!    carries the exec bit where the platform has one.
//! 3. `spawn` — the process starts over the mount's std pipes and takes
//!    its request envelope (the flag table's defaults; a check passes no
//!    flags).
//! 4. `initialize` — the child's first request is `initialize`, names the
//!    MCP revision this host serves and carries its `clientInfo`; the
//!    check answers it with the mount's own result (the same
//!    [`initialize_facts`](crate::extensions::mcp::initialize_facts) the
//!    mount writes, over an empty unlimited store).
//! 5. `notifications/initialized` — the child confirms the handshake with
//!    MCP's id-less notification, the one message that may precede its
//!    first request.
//! 6. `tools/list` — the check serves the shared tool table (the wire
//!    kit's one table, [`extension_tools_list`]): a `tools/list` request
//!    is answered with it, and a `tools/call` must name one of its tools.
//!
//! A `kind: codec` package (ADR-0834) runs stages 1-2 and then the
//! `relate-codec/1` handshake as its `initialize` stage, the session the
//! codec bridge runs at every open.
//!
//! A clean run then closes with one advisory status line about the
//! package's recorded GitHub pin (ADR-0449): `approved`, `drifted`, or
//! `not from a GitHub source`, read from the provenance marker and the
//! per-user trust store alone. The line is a report, never a stage: drift
//! does not stop the installed package from mounting (its bytes are the
//! ones that were approved, and the mount never consults the marker), so
//! it does not change the exit code — the install path is where a drifted
//! pin refuses. A marker or trust store that cannot be read is reported as
//! `unknown` with its own refusal text, never as one of the three states.
//!
//! The check opens no store and runs no tool: the handshake it answers
//! publishes an empty unlimited capacity ([`Capacity::new`]`(0, None)`) and
//! the session ends once the tool table is served — no tool executes, so a
//! check cannot touch any store, writes nothing and runs offline. The package's
//! executable does run, as a child process under the caller's user with no
//! sandbox (stages `spawn` to `tools/list`), so only a package the caller
//! would run is checked. The child's own work (the walk an author is still
//! writing) never runs: the check proves the mount contract, not the import.
//!
//! Exit codes follow ADR-0430 §5's split: the package's declaration and
//! contents (stages 1-2) are the usage/manifest class, exit 2; what the
//! package does when run (stages 3-6) is the runtime class, exit 1; a clean
//! check exits 0.
//!
//! Reads are bounded: each expected request waits at most the caller's
//! deadline — the same value the mount's handshake window uses
//! ([`READ_DEADLINE`](crate::extensions::protocol::READ_DEADLINE)) — through
//! the shared deadline reader the mount's session loop also reads with
//! (ADR-0442's deferred read deadline), so a child that writes nothing (or
//! stops mid-session) fails its stage instead of hanging the check. The
//! check bounds every stage because it is a diagnostic; the mount bounds
//! only the handshake, because a working import may be slow between calls.

use std::path::Path;
use std::time::Duration;

use relate_codec_host::manifest::PackagePayload;
use relate_codec_host::registry::{CodecEntry, Entry};
use relate_formatter::sanitize_error_text;

use crate::extensions::host::check_grammar;
use crate::extensions::manifest::Manifest;
use crate::extensions::registry::{self, ExtensionEntry, PackageEntry};

mod codec;
mod mcp;
mod pin;

use pin::pin_line;

/// The check's stages, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// `extension.json` present, decoded, and a grammar the mount accepts.
    Manifest,
    /// The declared executable exists and is executable.
    Executable,
    /// The child spawned and took its envelope.
    Spawn,
    /// `initialize` arrived and was answered.
    Initialize,
    /// `notifications/initialized` arrived.
    Initialized,
    /// The shared tool table was served.
    ToolTable,
}

impl Stage {
    /// The stage's line label — the word the report prints, so a failure
    /// always names the stage it happened at.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Manifest => "manifest",
            Self::Executable => "executable",
            Self::Spawn => "spawn",
            Self::Initialize => "initialize",
            Self::Initialized => "notifications/initialized",
            Self::ToolTable => "tools/list",
        }
    }
}

/// The check's whole result: one report line per stage that ran, in order,
/// and the stage that failed (if any).
pub(crate) struct Report {
    /// The printed report: `"<stage>: ok …"` per completed stage, and the
    /// failing stage's `"<stage>: failed: <refusal>"` last.
    pub(crate) lines: Vec<String>,
    /// The stage that refused the package; `None` for a clean check.
    pub(crate) failure: Option<Stage>,
}

impl Report {
    /// The process exit code (ADR-0430 §5's split): 0 clean, 2 for the
    /// package's declaration and contents (stages 1-2), 1 for what it does
    /// when run.
    pub(crate) fn exit_code(&self) -> i32 {
        match self.failure {
            None => 0,
            Some(Stage::Manifest | Stage::Executable) => 2,
            Some(_) => 1,
        }
    }
}

/// Run the check over the package directory `dir`, waiting at most
/// `deadline` for each expected request. Never opens a store, never runs a
/// tool, and always returns: every read is bounded and every child is
/// killed before the report is returned. The trust store the closing pin
/// line consults is the real environment's
/// ([`crate::extensions::trust::trust_path`] under the config dir).
pub(crate) fn check(dir: &Path, deadline: Duration) -> Report {
    let trust_file =
        crate::config_dir::config_dir().map(|config| crate::extensions::trust::trust_path(&config));
    check_with(dir, deadline, trust_file.as_deref())
}

/// [`check`] with the trust store's path supplied — the injectable twin
/// (`PackageRegistry::load`/`load_with`'s pattern), so the pin line's three
/// states are testable without a real config dir. `None` means no config
/// dir resolved: the pin line reports that it cannot read a store.
pub(crate) fn check_with(dir: &Path, deadline: Duration, trust_file: Option<&Path>) -> Report {
    let mut lines = Vec::new();
    match run(dir, deadline, &mut lines) {
        Ok(name) => {
            // The advisory pin line closes a passing run; an author reading
            // a failure is told what broke the mount, not what a pin says.
            lines.push(pin_line(&name, dir, trust_file));
            Report {
                lines,
                failure: None,
            }
        }
        Err(Failure { stage, detail }) => {
            lines.push(format!(
                "{}: failed: {}",
                stage.as_str(),
                sanitize_error_text(&detail)
            ));
            Report {
                lines,
                failure: Some(stage),
            }
        }
    }
}

/// One stage's refusal: which stage, and the refusal text it renders.
struct Failure {
    stage: Stage,
    detail: String,
}

impl Failure {
    fn at(stage: Stage, detail: impl Into<String>) -> Self {
        Self {
            stage,
            detail: detail.into(),
        }
    }
}

/// The stages in order, each appending its report line; the package's
/// name comes back for the closing pin line. The package's kind is
/// decided once, here: a command package runs the six mount stages
/// ([`mcp`]); a codec package (ADR-0834) runs the manifest and executable
/// stages and then the `relate-codec/1` handshake as its `initialize`
/// stage ([`codec`]).
fn run(dir: &Path, deadline: Duration, lines: &mut Vec<String>) -> Result<String, Failure> {
    let Entry {
        package_dir,
        package,
        manifest,
    } = stage_load(dir)?;
    let name = manifest.name().to_string();
    match manifest {
        Manifest::Command(manifest) => {
            check_grammar(&manifest)
                .map_err(|error| Failure::at(Stage::Manifest, error.to_string()))?;
            let entry = ExtensionEntry {
                package_dir,
                package,
                manifest,
            };
            stage_package(&entry, lines)?;
            mcp::run(&entry, deadline, lines)?;
        }
        Manifest::Codec(manifest) => {
            let entry = CodecEntry {
                package_dir,
                package,
                manifest,
            };
            stage_package(&entry, lines)?;
            codec::stage_initialize(&entry, deadline, lines)?;
        }
    }
    Ok(name)
}

// ---------------------------------------------------------------------
// 1-2: the package itself (the usage/manifest class)
// ---------------------------------------------------------------------

/// Stage 1's kind-blind half: load the package directory with the
/// registry's own loader and validator, then the protocol the host speaks
/// at the kind's mount point ([`PackagePayload::check_protocol`], the
/// install's own text). A command's `run` grammar is checked beside it in
/// [`run`]: the check refuses exactly what the machine would refuse at
/// load, install or mount.
fn stage_load(dir: &Path) -> Result<PackageEntry, Failure> {
    let entry = registry::load_package(dir)
        .map_err(|error| Failure::at(Stage::Manifest, error.to_string()))?;
    entry
        .manifest
        .check_protocol()
        .map_err(|mismatch| Failure::at(Stage::Manifest, mismatch.to_string()))?;
    Ok(entry)
}

/// Stages 1-2's report: the manifest line once every manifest refusal
/// has passed, then the executable stage.
fn stage_package<M: PackagePayload>(
    entry: &Entry<M>,
    lines: &mut Vec<String>,
) -> Result<(), Failure> {
    let manifest = &entry.manifest;
    lines.push(format!(
        "manifest: ok ({} {}, protocol {})",
        sanitize_error_text(manifest.name()),
        sanitize_error_text(manifest.version()),
        sanitize_error_text(manifest.protocol())
    ));
    stage_executable(entry, lines)
}

/// Stage 2: the declared executable resolves inside the package directory
/// (stage 1 guaranteed it cannot escape) to a regular file the platform
/// can execute.
fn stage_executable<M: PackagePayload>(
    entry: &Entry<M>,
    lines: &mut Vec<String>,
) -> Result<(), Failure> {
    let exe = entry.executable_path();
    let metadata = std::fs::metadata(&exe).map_err(|error| {
        let detail = match error.kind() {
            std::io::ErrorKind::NotFound => {
                format!("the extension executable {} does not exist", exe.display())
            }
            _ => format!(
                "cannot read the extension executable {}: {error}",
                exe.display()
            ),
        };
        Failure::at(Stage::Executable, detail)
    })?;
    if !metadata.is_file() {
        return Err(Failure::at(
            Stage::Executable,
            format!(
                "the extension executable {} is not a regular file",
                exe.display()
            ),
        ));
    }
    if !executable_bit(&metadata) {
        return Err(Failure::at(
            Stage::Executable,
            format!(
                "the extension executable {} is not executable",
                exe.display()
            ),
        ));
    }
    lines.push(format!(
        "executable: ok ({})",
        sanitize_error_text(&entry.manifest.executable().display().to_string())
    ));
    Ok(())
}

/// Whether the platform will run this file: the exec bits on unix, the
/// extension on platforms without one (where the spawn classifies it).
#[cfg(unix)]
fn executable_bit(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable_bit(_metadata: &std::fs::Metadata) -> bool {
    true
}

// The check's stages and session are pinned in `check/tests.rs` (the
// extension tree's dir-module pattern) so this file stays scannable beside
// the stages it documents, under the repo's 1k-line budget.
#[cfg(test)]
mod tests;
