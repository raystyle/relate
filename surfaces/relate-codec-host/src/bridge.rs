//! The folder codec bridge (ADR-0834 §1, §5): the host's one
//! [`FolderCodec`] for an installed codec, driving its `kind: codec` child
//! over `relate-codec/1`.
//!
//! The bridge keeps one codec session per store (ADR-0837 §1): the child
//! is spawned and initialized once, then answers every `select`,
//! `decode`, `encode` and `check` — the commit gate checks every commit
//! of a codec that refuses at commit. Each call is bound
//! by the message cap and one deadline. A codec refusal keeps the session
//! and reaches the engine as a [`FolderCodecError::Codec`], its kind kept;
//! a request the bridge cannot send (past the message cap, or not
//! encodable) is refused before it reaches the child, the session kept;
//! any other failure kills and reaps the child and is the transport's,
//! and the next call spawns a fresh one, as it does when the child exited
//! between calls. A fresh session's handshake must declare what the first
//! one did — every [`CodecInfo`] member — or the call refuses. Every
//! failure fails the open, the commit or the checkpoint closed before a
//! file is touched. The two optional methods (`implicitKeys`,
//! `legacyRelIdentities`) read a child's `-32601` as their empty answer.
//! A codec that needs more than [`RESPAWN_BUDGET`] fresh sessions within
//! [`RESPAWN_WINDOW`] latches the bridge failed: every later call refuses
//! until the store is reopened.
//!
//! Before every spawn the package directory and the executable are
//! resolved through their links: the executable must sit inside the
//! package directory, and on unix the extensions directory holding the
//! package, the package directory and the executable must each be owned
//! by the user running the host (or root) and writable by their owner
//! alone. A store that pins its codec's SHA-256 has the resolved
//! executable's bytes digested then too — the first session's and every
//! respawn's — so a package changed under a running store never serves
//! it. The child is spawned by that resolved path, so a file swapped in
//! between the checks and the exec — by an account that can already
//! write the owner-only package directory — is the residual race.
//!
//! The child runs isolated ([`child::isolated_command`]): its environment
//! cleared to the variables it needs to start, its working directory its
//! package directory, and on unix its own process group, killed whole
//! when its session breaks. Refusals name the package and its version,
//! never a host path; what the child says on stderr goes to the host's
//! own stderr, sanitized, never into an error a remote client reads.

mod cache;
mod session;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use relate::folder_codec::{
    check_view_file_name, CheckAnswer, CodecInfo, CodecOntology, CodecRel, CodecSettings,
    CodecState, DecodeInput, Decoded, EncodeInput, Encoded, FolderCodec, FolderCodecError,
    FolderFile, GraphDelta,
};
use relate_formatter::sanitize_error_text;
use relate_wire::codec::{
    CheckParams, CodecRequest, DecodeParams, DecodeResult, EncodeParams, EncodeResult,
    ImplicitKeysResult, InitializeResult, LegacyRelIdentitiesResult, SelectParams, SelectResult,
    WireFile, WireOntology,
};
use serde::de::DeserializeOwned;

use self::cache::{exchange_cached, settle, CallDigests};
#[cfg(test)]
use self::session::stderr_report;
use self::session::{CallError, Session, Slot, SlotError, RESPAWN_BUDGET, RESPAWN_WINDOW};
use crate::child;
use crate::registry::CodecEntry;

/// How long one codec call may take, from request to answer.
pub const CODEC_DEADLINE: Duration = Duration::from_secs(120);

/// An installed codec child as a [`FolderCodec`]: its [`CodecInfo`] is
/// the validated handshake's, named by the manifest's `format` — the
/// store's codec name — and versioned by the package.
pub struct CodecBridge {
    launcher: Launcher,
    info: CodecInfo,
    slot: Mutex<Slot>,
}

impl fmt::Debug for CodecBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodecBridge")
            .field("launcher", &self.launcher)
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// What a handshake declares beyond its identity, as a refusal names it:
/// the defaults of the later members unspoken.
fn describe(info: &CodecInfo) -> String {
    let quoted = |names: &[String]| {
        names
            .iter()
            .map(|name| format!("'{}'", sanitize_error_text(name)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut text = format!(
        "file extensions [{}], {}, refusing at {}",
        quoted(&info.file_extensions),
        if info.wants_ontology {
            "the ontology"
        } else {
            "no ontology"
        },
        info.refusal_point.as_str()
    );
    if info.walks_hidden_files {
        text.push_str(", hidden files");
    }
    if !info.view_file_names.is_empty() {
        text.push_str(&format!(", views [{}]", quoted(&info.view_file_names)));
    }
    if !info.checks_loaded_graph {
        text.push_str(", its loaded graph unchecked");
    }
    if info.session_cache {
        text.push_str(", session cache");
    }
    text
}

/// Why an installed codec could not be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// The executable's SHA-256 is not the one the store pins.
    Digest(String),
    /// The child could not be spawned, or its handshake failed.
    Failed(String),
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Digest(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

impl CodecBridge {
    /// Run the `initialize` handshake — the child must answer the
    /// manifest's name and version — and build the bridge from it. The
    /// session stays open for the store's calls. With `sha256`, every
    /// spawn first digests the executable and refuses another.
    pub fn connect(
        entry: &CodecEntry,
        sha256: Option<&str>,
        settings: CodecSettings,
        deadline: Duration,
    ) -> Result<Self, ConnectError> {
        let launcher = Launcher {
            package: entry.manifest.name.clone(),
            version: entry.manifest.version.clone(),
            package_dir: entry.package_dir.clone(),
            executable: entry.manifest.executable.clone(),
            sha256: sha256.map(str::to_ascii_lowercase),
            settings,
            deadline,
        };
        let (session, declared) = launcher.start()?;
        Ok(Self {
            launcher,
            info: CodecInfo {
                name: entry.manifest.format.clone(),
                ..declared
            },
            slot: Mutex::new(Slot::new(session)),
        })
    }

    /// The handshake as `check` reports it.
    pub fn file_extensions(&self) -> &[String] {
        &self.info.file_extensions
    }

    /// Whether the store's session can serve the next call without a
    /// respawn — the decision [`Self::call`] makes, observable to tests.
    #[cfg(test)]
    fn session_usable(&self) -> bool {
        self.slot
            .lock()
            .expect("the codec session is not poisoned")
            .is_live()
    }

    /// One call on the store's session — a fresh one, whose handshake
    /// must answer the recorded facts, when the last broke or its child
    /// exited, within the respawn budget. A codec refusal stays typed and
    /// keeps the session, as does a request the bridge cannot send; a
    /// broken session is dropped and its failure is the transport's; a
    /// poisoned session mutex refuses until the store is reopened.
    fn run_call<R>(
        &self,
        call: impl FnOnce(&mut Session) -> Result<R, CallError>,
    ) -> Result<R, FolderCodecError> {
        let mut slot = self.slot.lock().map_err(|_| {
            FolderCodecError::Transport(format!(
                "{}: the codec session is poisoned; it serves no more calls until the store is \
                 reopened",
                self.launcher.label()
            ))
        })?;
        slot.run(Instant::now(), || self.respawn(), call)
            .map_err(|error| match error {
                SlotError::Latched => FolderCodecError::Transport(self.latched_message()),
                SlotError::Respawn(message) => FolderCodecError::Transport(message),
                SlotError::Call(CallError::Refused(refusal)) => FolderCodecError::Codec(refusal),
                SlotError::Call(
                    CallError::CacheMiss(message)
                    | CallError::Unsent(message)
                    | CallError::Broken(message),
                ) => FolderCodecError::Transport(message),
            })
    }

    fn call_cached<'a, T: DeserializeOwned>(
        &self,
        files: &'a [FolderFile],
        ontology: Option<&'a CodecOntology>,
        build: impl Fn(Vec<WireFile<'a>>, WireOntology<'a>) -> CodecRequest<'a>,
    ) -> Result<T, FolderCodecError> {
        let deadline = self.launcher.deadline;
        if !self.info.session_cache {
            let inline_files = files.iter().map(WireFile::inline).collect();
            let request = build(inline_files, WireOntology::from_option(ontology));
            return self.run_call(|session| {
                let outcome = session.exchange(&request, deadline);
                settle(session, outcome, None)
            });
        }
        let digests = CallDigests::compute(files, ontology);
        self.run_call(|session| exchange_cached(session, deadline, &digests, build))
    }

    /// Run an optional codec method on the store's session: `None` when the
    /// child does not serve it.
    fn call_optional<T: DeserializeOwned>(
        &self,
        request: CodecRequest<'_>,
    ) -> Result<Option<T>, FolderCodecError> {
        self.run_call(|session| session.exchange_optional(&request, self.launcher.deadline))
    }

    /// Why a latched bridge refuses every call.
    fn latched_message(&self) -> String {
        format!(
            "{} restarted {RESPAWN_BUDGET} times within {RESPAWN_WINDOW:?}; it serves no more \
             calls until the store is reopened",
            self.launcher.label()
        )
    }

    /// A fresh session for a store whose last one broke or exited: its
    /// handshake must declare what the first session did, which the
    /// store's open was built on.
    fn respawn(&self) -> Result<Session, String> {
        let (mut session, declared) = self.launcher.start().map_err(|e| e.to_string())?;
        let opened = CodecInfo {
            name: declared.name.clone(),
            ..self.info.clone()
        };
        if declared != opened {
            session.kill();
            return Err(format!(
                "the restarted codec declared {}, but the store opened with {}",
                describe(&declared),
                describe(&opened)
            ));
        }
        Ok(session)
    }
}

/// Every member of a call's input rides the wire — the recorded state,
/// the value-encoding marker and the vector-indexed properties beside the
/// files and the ontology — and the codec's answered state is the one the
/// load or the checkpoint leaves (none answered: empty).
impl FolderCodec for CodecBridge {
    fn info(&self) -> &CodecInfo {
        &self.info
    }

    fn select(
        &self,
        paths: &[String],
        ontology: Option<&CodecOntology>,
    ) -> Result<Vec<String>, FolderCodecError> {
        self.call_cached(&[], ontology, |_, ontology| {
            CodecRequest::Select(SelectParams {
                paths: Cow::Borrowed(paths),
                ontology,
            })
        })
        .map(|selected: SelectResult| selected.paths)
    }

    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        self.call_cached::<DecodeResult>(input.files, input.ontology, |files, ontology| {
            CodecRequest::Decode(DecodeParams {
                files,
                ontology,
                state: Cow::Borrowed(input.state),
                value_encoding: input.value_encoding,
            })
        })
        .map(Decoded::from)
    }

    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        self.call_cached::<EncodeResult>(input.files, input.ontology, |files, ontology| {
            CodecRequest::Encode(EncodeParams {
                files,
                graph: Cow::Borrowed(input.graph),
                ontology,
                state: Cow::Borrowed(input.state),
                vector_properties: Cow::Borrowed(input.vector_properties),
            })
        })
        .map(Encoded::from)
    }

    fn check(
        &self,
        paths: &[String],
        files: &[FolderFile],
        delta: &GraphDelta,
        ontology: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        self.call_cached(files, ontology, |files, ontology| {
            CodecRequest::Check(CheckParams {
                paths: Cow::Borrowed(paths),
                files,
                delta: Cow::Borrowed(delta),
                ontology,
            })
        })
    }

    fn implicit_keys(
        &self,
        state: &CodecState,
    ) -> Result<BTreeMap<String, String>, FolderCodecError> {
        Ok(self
            .call_optional::<ImplicitKeysResult>(CodecRequest::implicit_keys(state))?
            .map(|answer| answer.keys)
            .unwrap_or_default())
    }

    fn legacy_rel_identities(
        &self,
        rels: &[CodecRel],
    ) -> Result<Vec<Option<String>>, FolderCodecError> {
        Ok(self
            .call_optional::<LegacyRelIdentitiesResult>(CodecRequest::legacy_rel_identities(rels))?
            .map_or_else(|| vec![None; rels.len()], |answer| answer.identities))
    }
}

/// How an installed codec's sessions start: the package identity its
/// handshake must answer, its directory and its executable (relative to
/// it) and the digest it must have, the settings its handshake carries
/// and the per-call deadline.
#[derive(Debug)]
struct Launcher {
    package: String,
    version: String,
    package_dir: PathBuf,
    executable: PathBuf,
    sha256: Option<String>,
    settings: CodecSettings,
    deadline: Duration,
}

impl Launcher {
    /// The package as every refusal names it.
    fn label(&self) -> String {
        format!(
            "codec package '{}' {}",
            sanitize_error_text(&self.package),
            sanitize_error_text(&self.version)
        )
    }

    fn refusal(&self, detail: impl fmt::Display) -> ConnectError {
        ConnectError::Failed(format!("{}: {detail}", self.label()))
    }

    /// Resolve and check the executable, check the pinned digest, spawn
    /// one isolated session and run the `initialize` handshake,
    /// validating it ([`Self::validate`]).
    fn start(&self) -> Result<(Session, CodecInfo), ConnectError> {
        let (package_dir, executable) = self.resolve()?;
        self.verify_digest(&executable)?;
        let mut session = Session::spawn(
            child::isolated_command(&executable, &package_dir),
            self.label(),
        )
        .map_err(|error| self.refusal(error))?;
        let handshake = session
            .exchange::<InitializeResult>(&CodecRequest::initialize(&self.settings), self.deadline)
            .map_err(CallError::into_message)
            .and_then(|result| result.into_info().map_err(|e| e.to_string()))
            .and_then(|info| self.validate(info));
        match handshake {
            Ok(facts) => Ok((session, facts)),
            Err(message) => {
                session.kill();
                Err(ConnectError::Failed(message))
            }
        }
    }

    /// The package directory and the executable, each resolved through
    /// its links: the executable must resolve inside the directory, and
    /// on unix the extensions directory holding the package, the package
    /// directory and the executable must each pass [`check_trusted`].
    fn resolve(&self) -> Result<(PathBuf, PathBuf), ConnectError> {
        let extensions_dir = self
            .package_dir
            .parent()
            .map(std::fs::canonicalize)
            .ok_or_else(|| self.refusal("its package directory has no extensions directory"))?
            .map_err(|e| self.refusal(format!("cannot resolve its extensions directory: {e}")))?;
        check_trusted(&extensions_dir, "extensions directory")
            .map_err(|detail| self.refusal(detail))?;
        let package_dir = std::fs::canonicalize(&self.package_dir)
            .map_err(|e| self.refusal(format!("cannot resolve its package directory: {e}")))?;
        check_trusted(&package_dir, "package directory").map_err(|detail| self.refusal(detail))?;
        let executable = std::fs::canonicalize(package_dir.join(&self.executable))
            .map_err(|e| self.refusal(format!("cannot resolve its executable: {e}")))?;
        if !executable.starts_with(&package_dir) {
            return Err(self.refusal("its executable resolves outside the package directory"));
        }
        check_trusted(&executable, "executable").map_err(|detail| self.refusal(detail))?;
        Ok((package_dir, executable))
    }

    /// The executable's SHA-256 against the pinned one; nothing pinned
    /// admits any executable.
    fn verify_digest(&self, executable: &Path) -> Result<(), ConnectError> {
        let Some(pinned) = &self.sha256 else {
            return Ok(());
        };
        let actual = file_sha256(executable)
            .map_err(|e| self.refusal(format!("cannot read its executable: {e}")))?;
        if &actual == pinned {
            return Ok(());
        }
        Err(ConnectError::Digest(format!(
            "{}: its executable has sha256 {actual}, not the pinned {pinned}",
            self.label()
        )))
    }

    /// The one handshake validator, for the first session and every
    /// respawn: the protocol (already checked), the package's name and
    /// version, then every declared view file name
    /// ([`check_view_file_name`]). A respawn compares the rest itself
    /// ([`CodecBridge::respawn`]).
    fn validate(&self, info: CodecInfo) -> Result<CodecInfo, String> {
        if (info.name.as_str(), info.version.as_str()) != (&self.package, &self.version) {
            return Err(format!(
                "the codec answered initialize as '{} {}', but its manifest names '{} {}'",
                sanitize_error_text(&info.name),
                sanitize_error_text(&info.version),
                sanitize_error_text(&self.package),
                sanitize_error_text(&self.version)
            ));
        }
        for name in &info.view_file_names {
            if let Err(refusal) = check_view_file_name(name) {
                return Err(format!(
                    "the codec declared the view file name '{}': {refusal}",
                    sanitize_error_text(name)
                ));
            }
        }
        Ok(info)
    }
}

/// Refuse a launch path — `what` names which — another account could
/// change: on unix, one owned by neither the process's effective user
/// nor root, or carrying any group or other write bit
/// ([`untrusted_by`]).
#[cfg(unix)]
fn check_trusted(path: &Path, what: &str) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path).map_err(|e| format!("cannot read its {what}: {e}"))?;
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    let euid = unsafe { libc::geteuid() };
    match untrusted_by(what, metadata.mode(), metadata.uid(), euid) {
        Some(refusal) => Err(refusal),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn check_trusted(_path: &Path, _what: &str) -> Result<(), String> {
    Ok(())
}

/// Why a launch path with `mode`, owned by `owner`, is not one a process
/// running as `euid` may trust — `None` when it is: its owner must be
/// `euid` or root, and no group or other write bit may be set.
#[cfg(unix)]
fn untrusted_by(what: &str, mode: u32, owner: u32, euid: u32) -> Option<String> {
    if owner != euid && owner != 0 {
        return Some(format!(
            "its {what} is owned by another account (uid {owner}); it must be owned by the \
             user running relate (uid {euid}) or by root"
        ));
    }
    (mode & 0o022 != 0).then(|| {
        format!(
            "its {what} is writable by group or others (mode {:03o}); clear the group and \
             other write bits",
            mode & 0o777
        )
    })
}

/// The lowercase hex SHA-256 of the file at `path`, read in chunks.
#[expect(clippy::large_stack_arrays, reason = "fixed buffer by design")]
fn file_sha256(path: &Path) -> std::io::Result<String> {
    use sha2::Digest;
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => hasher.update(&chunk[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(test)]
mod cache_tests;
#[cfg(all(test, unix))]
mod e2e_tests;
#[cfg(test)]
mod tests;
