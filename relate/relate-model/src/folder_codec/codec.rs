use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{
    CheckAnswer, CodecGraph, CodecOntology, CodecRel, EncodeGraph, FolderCodecError, FolderFile,
    FolderPatch, GraphDelta, RefusalPoint,
};

/// What a folder codec declares about itself (ADR-0834 §5, ADR-0877):
/// its identity, the file extensions (without the dot) it reads, whether
/// it asks for the store's ontology, where it refuses, whether the walk
/// offers it hidden files, the file names of its generated views, and
/// whether the open checks the graph it decodes against the store's
/// graph type. The `initialize` answer of `relate-codec/1` carries it;
/// every member past the extensions is absent on the wire while it holds
/// its default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[expect(clippy::struct_excessive_bools, reason = "predates the lint")]
pub struct CodecInfo {
    pub name: String,
    pub version: String,
    pub file_extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wants_ontology: bool,
    #[serde(default, skip_serializing_if = "RefusalPoint::is_commit")]
    pub refusal_point: RefusalPoint,
    /// Whether the walk offers hidden files (`.env`) to `select`
    /// (ADR-0863), an opt-in; files under a hidden directory are never
    /// offered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub walks_hidden_files: bool,
    /// The file names (at any depth, matched ASCII case-insensitively)
    /// of the codec's generated views (ADR-0877): never offered, never
    /// guarded, rewritten by any patch that writes them, and deleted at
    /// the checkpoint whose patch does not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub view_file_names: Vec<String>,
    /// Whether the open checks the graph a load installs against the
    /// graph type the store serves under (ADR-0837).
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub checks_loaded_graph: bool,
    /// Opt-in bounded per-session cache for content-addressed file and ontology refs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_cache: bool,
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

impl CodecInfo {
    /// An identity with every declaration at its default: no file
    /// extensions, no ontology, refusing at commit, no hidden files
    /// offered, no views, its loaded graph checked.
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            file_extensions: Vec::new(),
            wants_ontology: false,
            refusal_point: RefusalPoint::Commit,
            walks_hidden_files: false,
            view_file_names: Vec::new(),
            checks_loaded_graph: true,
            session_cache: false,
        }
    }

    /// Whether `path`'s file name ends in one of the declared file
    /// extensions — the selection [`FolderCodec::select`] keeps by
    /// default.
    pub fn has_file_extension(&self, path: &str) -> bool {
        std::path::Path::new(path)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| self.file_extensions.iter().any(|known| known == extension))
    }

    /// Whether the `/`-separated `path` names one of the codec's views.
    pub fn is_view(&self, path: &str) -> bool {
        let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
        self.view_file_names
            .iter()
            .any(|view| view.eq_ignore_ascii_case(name))
    }
}

/// Whether `name` is a codec name a store may record or declare: 1 to 64
/// characters of `A-Z`, `a-z`, `0-9`, `.`, `_` and `-` — the one check
/// `relate.yaml`'s `folder.codec`, a sidecar's `codec_name` and an
/// installed codec's format share.
///
/// ```
/// use relate_model::folder_codec::is_codec_name;
///
/// assert!(is_codec_name("lines-1.2"));
/// assert!(!is_codec_name("my codec"));
/// ```
pub fn is_codec_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// A folder format's codec (ADR-0834 §1, ADR-0877): selects the folder's
/// files it reads (ADR-0863), decodes them into a keyed graph and encodes
/// a checkpoint into a patch of those files. A codec never touches the
/// disk — the host reads the files it selects, and applies the patch it
/// answers with under the journal and the external-write guard. One
/// implementation runs in the host's process or behind `relate-codec/1`.
/// A refusal or a failure to answer is a [`FolderCodecError`]; the host
/// fails the open, the commit or the checkpoint closed on every one.
pub trait FolderCodec: Send + Sync + fmt::Debug {
    /// What the codec declares: its `name` is recorded in the store's
    /// sidecar, and a store reopens only with the codec of that name.
    fn info(&self) -> &CodecInfo;

    /// The offered `/`-separated folder-relative paths the codec reads
    /// (ADR-0863), each decided on its path alone: the load offers every
    /// walked file, and a patch's new path is offered before it is
    /// written. Files under hidden directories (`.relate/` among them),
    /// the codec's views, paths the store's exclusion list names and the
    /// store's own files never are. An answer outside the offer refuses.
    /// By default, the paths whose file extension
    /// [`CodecInfo::file_extensions`] declares.
    fn select(
        &self,
        paths: &[String],
        _ontology: Option<&CodecOntology>,
    ) -> Result<Vec<String>, FolderCodecError> {
        Ok(paths
            .iter()
            .filter(|path| self.info().has_file_extension(path))
            .cloned()
            .collect())
    }

    /// Decode every selected file into a graph whose node keys are unique
    /// and stable across reloads of unchanged files, and the codec's
    /// state as this load leaves it.
    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError>;

    /// Encode a graph over the files as last loaded: the full new bytes
    /// of every changed file, the paths to delete, the key of every node
    /// that had none or whose key changed, and the codec's state as the
    /// checkpoint leaves it.
    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError>;

    /// Prepares an incremental checkpoint encode, returning [`IncrementalPrepare::Declined`] by default.
    fn prepare_incremental_encode(
        &self,
        _input: IncrementalPrepareInput<'_>,
    ) -> Result<IncrementalPrepare, FolderCodecError> {
        Ok(IncrementalPrepare::Declined)
    }

    /// Optional incremental encode over dirty nodes, returning [`IncrementalEncoded::Declined`] to fall back to [`Self::encode`].
    fn encode_incremental(
        &self,
        _input: IncrementalEncodeInput<'_>,
    ) -> Result<IncrementalEncoded, FolderCodecError> {
        Ok(IncrementalEncoded::Declined)
    }

    /// Whether a commit's `delta` can be encoded (ADR-0837 §1), called
    /// before the commit's WAL append on a [`RefusalPoint::Commit`] codec
    /// only. The first call carries no `paths`; an answer of
    /// [`CheckAnswer::Need`] calls again with every path asked for so far
    /// in `paths` and, in `files`, those of them the folder holds.
    fn check(
        &self,
        paths: &[String],
        files: &[FolderFile],
        delta: &GraphDelta,
        ontology: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError>;

    /// The label → key-property pairs the codec's state names unique
    /// (ADR-0877): the open installs each as an implicit uniqueness
    /// constraint.
    fn implicit_keys(
        &self,
        _state: &CodecState,
    ) -> Result<BTreeMap<String, String>, FolderCodecError> {
        Ok(BTreeMap::new())
    }

    /// The identity an older engine recorded each of `rels`' ids under,
    /// when it differs from the host's (ADR-0877), one answer per
    /// relationship in order: asked once, at the load, for the
    /// relationships the sidecar holds no id for under the host's
    /// identity; the next sidecar write records the host's.
    fn legacy_rel_identities(
        &self,
        rels: &[CodecRel],
    ) -> Result<Vec<Option<String>>, FolderCodecError> {
        Ok(vec![None; rels.len()])
    }
}

/// A codec's own state (ADR-0877): the keys it records in the store's
/// sidecar beside the host's — its learned facts — handed back on every
/// decode and encode. Empty for a codec that keeps none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CodecState(pub Map<String, Value>);

impl CodecState {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What a decode reads.
#[derive(Debug, Clone, Copy)]
pub struct DecodeInput<'a> {
    /// The files the codec selected, with their bytes.
    pub files: &'a [FolderFile],
    /// The store's committed ontology in its canonical JSON form, when
    /// the codec asks for it and the store has one.
    pub ontology: Option<&'a CodecOntology>,
    /// The codec's state as the last sidecar recorded it.
    pub state: &'a CodecState,
    /// The store's value-encoding marker ([`super::value_marker`]): how
    /// a codec whose files carry the engine's tagged property values
    /// reads them.
    pub value_encoding: u64,
}

/// What a decode answers: the keyed graph, and the codec's state as the
/// load leaves it.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    pub graph: CodecGraph,
    pub state: CodecState,
}

/// What an encode reads.
#[derive(Debug, Clone, Copy)]
pub struct EncodeInput<'a> {
    /// The codec's files as the last load or checkpoint left them.
    pub files: &'a [FolderFile],
    /// The graph to encode.
    pub graph: &'a EncodeGraph,
    /// The store's committed ontology, as [`DecodeInput::ontology`].
    pub ontology: Option<&'a CodecOntology>,
    /// The codec's state as the last sidecar recorded it.
    pub state: &'a CodecState,
    /// The `(label, property)` pairs a vector index covers.
    pub vector_properties: &'a BTreeSet<(String, String)>,
}

/// Inputs for [`FolderCodec::prepare_incremental_encode`].
#[derive(Debug, Clone, Copy)]
pub struct IncrementalPrepareInput<'a> {
    /// Every existing codec data path currently present in the folder.
    pub existing_paths: &'a BTreeSet<String>,
    /// Engine ids of nodes created, deleted, or modified since the last checkpoint.
    pub dirty_nodes: &'a BTreeSet<i64>,
    /// Engine id to recorded codec key mapping from the previous sidecar manifest.
    pub recorded_keys: &'a BTreeMap<i64, String>,
    /// The graph to encode at the checkpoint cut.
    pub graph: &'a EncodeGraph,
    /// The codec's state as the last sidecar recorded it.
    pub state: &'a CodecState,
}

/// Outcome of [`FolderCodec::prepare_incremental_encode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncrementalPrepare {
    /// Incremental encode cannot handle this checkpoint; fall back to [`FolderCodec::encode`].
    Declined,
    /// Incremental encode can proceed after expanding dirty nodes and loading requested paths.
    Ready {
        /// Additional node ids whose files must be re-encoded alongside the base dirty set.
        extra_dirty_nodes: BTreeSet<i64>,
        /// Existing folder paths whose current bytes must be loaded before encoding.
        paths_to_load: BTreeSet<String>,
    },
}

/// Existing folder file state supplied to [`FolderCodec::encode_incremental`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingFile<'a> {
    PathOnly,
    Loaded(&'a [u8]),
}

/// Inputs for [`FolderCodec::encode_incremental`].
#[derive(Debug, Clone, Copy)]
pub struct IncrementalEncodeInput<'a> {
    /// Every existing codec data path mapped to whether its current bytes were loaded.
    pub existing: &'a BTreeMap<String, ExistingFile<'a>>,
    /// Engine ids of nodes created, deleted, or modified since the last checkpoint.
    pub dirty_nodes: &'a BTreeSet<i64>,
    /// The graph to encode at the checkpoint cut.
    pub graph: &'a EncodeGraph,
    /// The store's committed ontology, when the codec requests it and the store has one.
    pub ontology: Option<&'a CodecOntology>,
    /// The codec's state as the last sidecar recorded it.
    pub state: &'a CodecState,
    /// The `(label, property)` pairs covered by a vector index.
    pub vector_properties: &'a BTreeSet<(String, String)>,
}

/// Outcome of [`FolderCodec::encode_incremental`].
#[derive(Debug, Clone, PartialEq)]
pub enum IncrementalEncoded {
    /// Incremental encode produced a patch and updated state.
    Encoded(Encoded),
    /// Incremental encode cannot handle this checkpoint; fall back to [`FolderCodec::encode`].
    Declined,
}

/// What an encode answers: the patch, and the codec's state as the
/// checkpoint leaves it.
#[derive(Debug, Clone, PartialEq)]
pub struct Encoded {
    pub patch: FolderPatch,
    pub state: CodecState,
}

/// A codec's settings (ADR-0877): the configuration the store or the
/// open hands the codec when it is resolved, before any call. Empty for
/// a codec configured by nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CodecSettings(pub Map<String, Value>);

impl CodecSettings {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What a store pins of the codec it names: a version requirement the
/// resolved codec's version must meet, and the SHA-256 of its package.
/// An unset member pins nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodecPin {
    pub version: Option<String>,
    pub sha256: Option<String>,
}

impl CodecPin {
    /// A pin from its declared spellings, validated: `version` a semver
    /// requirement (`^1.2`, `>=1, <2`), `sha256` 64 hexadecimal digits,
    /// kept lowercase. The refusal names the member it refuses.
    pub fn parse(version: Option<&str>, sha256: Option<&str>) -> Result<Self, String> {
        let version = version
            .map(|req| {
                semver::VersionReq::parse(req)
                    .map(|_| req.to_string())
                    .map_err(|e| format!("version {req:?} is not a semver requirement: {e}"))
            })
            .transpose()?;
        let sha256 = sha256
            .map(|digest| {
                if digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    Ok(digest.to_ascii_lowercase())
                } else {
                    Err(format!("sha256 {digest:?} is not 64 hexadecimal digits"))
                }
            })
            .transpose()?;
        Ok(Self { version, sha256 })
    }

    /// Whether the pin pins nothing.
    pub fn is_empty(&self) -> bool {
        self.version.is_none() && self.sha256.is_none()
    }

    /// Whether the codec `name` at `version` meets the pin's version
    /// requirement; a pin without one admits every version.
    pub fn check_version(&self, name: &str, version: &str) -> Result<(), CodecResolveError> {
        let Some(req) = &self.version else {
            return Ok(());
        };
        let miss = |detail: String| CodecResolveError::PinMismatch {
            name: name.to_string(),
            detail,
        };
        let req = semver::VersionReq::parse(req)
            .map_err(|e| miss(format!("version {req:?} is not a semver requirement: {e}")))?;
        let found = semver::Version::parse(version).map_err(|e| {
            miss(format!(
                "its version {version:?} is not a semver version: {e}"
            ))
        })?;
        if req.matches(&found) {
            Ok(())
        } else {
            Err(miss(format!("version {version} does not meet {req}")))
        }
    }
}

/// Resolves the folder codec a store names into a codec to open it with
/// — the host's one seam for codecs: the store names a codec, the host
/// supplies it. A provider answers the built-in codecs it knows and the
/// ones its host installed, never one the store carries.
pub trait CodecProvider: Send + Sync + fmt::Debug {
    /// The codec named `name`, meeting `pin` and configured by
    /// `settings`.
    fn resolve(
        &self,
        name: &str,
        pin: &CodecPin,
        settings: &CodecSettings,
    ) -> Result<Arc<dyn FolderCodec>, CodecResolveError>;
}

/// Why a provider could not resolve a codec; every variant names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecResolveError {
    /// No codec of that name is available to this host.
    Unavailable { name: String },
    /// A codec of that name is available, but not the one the store pins.
    PinMismatch { name: String, detail: String },
    /// The codec is available but could not be started or configured.
    Failed { name: String, message: String },
    /// The store names the codec `name`, and the open supplies or
    /// requests the codec `supplied`.
    Mismatch { name: String, supplied: String },
    /// The store names the codec `name`, and its sidecar records the
    /// codec `recorded`.
    RecordedMismatch { name: String, recorded: String },
    /// The host has no provider to resolve a codec through: `surface`
    /// resolves the built-in codecs only.
    NoProvider { name: String, surface: String },
    /// The codec declares a name no store may record: one outside
    /// [`is_codec_name`], or a built-in snapshot codec's other than the
    /// markdown codec's exact `markdown`.
    InvalidName { name: String },
}

impl CodecResolveError {
    pub fn name(&self) -> &str {
        match self {
            Self::Unavailable { name }
            | Self::PinMismatch { name, .. }
            | Self::Failed { name, .. }
            | Self::Mismatch { name, .. }
            | Self::RecordedMismatch { name, .. }
            | Self::NoProvider { name, .. }
            | Self::InvalidName { name } => name,
        }
    }
}

impl fmt::Display for CodecResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable { name } => write!(f, "folder codec '{name}' is not available"),
            Self::PinMismatch { name, detail } => {
                write!(
                    f,
                    "folder codec '{name}' does not match the store's pin: {detail}"
                )
            }
            Self::Failed { name, message } => write!(f, "folder codec '{name}': {message}"),
            Self::Mismatch { name, supplied } => write!(
                f,
                "the store names folder codec '{name}', but the open uses codec '{supplied}'"
            ),
            Self::RecordedMismatch { name, recorded } => write!(
                f,
                "the store names folder codec '{name}', but its sidecar records folder codec \
                 '{recorded}'"
            ),
            Self::NoProvider { name, surface } => write!(
                f,
                "folder codec '{name}' is not available: {surface} has no folder codec \
                 provider and resolves the built-in codecs only"
            ),
            Self::InvalidName { name } => write!(
                f,
                "folder codec '{name}' cannot serve a store: a codec's name is 1 to 64 of \
                 A-Z, a-z, 0-9, '.', '_' and '-', and no built-in snapshot codec's but \
                 'markdown'"
            ),
        }
    }
}

impl std::error::Error for CodecResolveError {}
