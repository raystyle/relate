//! The folder codec exchange types (ADR-0834): the files a codec reads,
//! the keyed graph it decodes them into, the id-carrying graph the host
//! hands back at checkpoint, the patch the codec answers with, and the
//! commit check's delta, answer and refusal point (ADR-0837 §1) — and the
//! codec itself: the [`FolderCodec`] trait, what it declares
//! ([`CodecInfo`]), its inputs and answers, the [`CodecProvider`] a host
//! resolves a store's named codec through, and the value-marker table
//! ([`value_marker`]).
//!
//! Engine-free on purpose: the storage seam, the CLI bridge and the codec
//! children all speak these types, and a codec links no engine — one
//! implementation runs in the host's process or behind `relate-codec/1`.

use std::fmt;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::CypherValue;

mod codec;
pub mod value_marker;

pub use codec::{
    is_codec_name, CodecInfo, CodecPin, CodecProvider, CodecResolveError, CodecSettings,
    CodecState, DecodeInput, Decoded, EncodeInput, Encoded, ExistingFile, FolderCodec,
    IncrementalEncodeInput, IncrementalEncoded, IncrementalPrepare, IncrementalPrepareInput,
};

/// The filesystem component cap every folder codec produces within
/// (ADR-0875): 255 UTF-8 bytes, the `NAME_MAX` of ext4, APFS and NTFS.
pub const MAX_COMPONENT_BYTES: usize = 255;

/// The byte length the host's atomic file writer appends to a file
/// name while staging a write (`".tmp-"` plus 32 lowercase hex digits),
/// pinned against the storage VFS's producer by unit test. A codec's
/// final file-name segment must leave room for it so `atomic_write`
/// never trips `ENAMETOOLONG` mid-apply.
pub const ATOMIC_TEMP_SUFFIX_BYTES: usize = 37;

/// The largest final file-name segment a folder codec may emit
/// (ADR-0875): [`MAX_COMPONENT_BYTES`] minus
/// [`ATOMIC_TEMP_SUFFIX_BYTES`].
pub const MAX_FILE_NAME_BYTES: usize = MAX_COMPONENT_BYTES - ATOMIC_TEMP_SUFFIX_BYTES;

/// The whole folder-relative path budget every folder codec produces
/// within (ADR-0875): 512 UTF-8 bytes — generous for real folder
/// nesting and safely under macOS's 1024-byte `PATH_MAX` (root
/// included), so deeply nested keys refuse before the apply runs.
pub const MAX_FOLDER_PATH_BYTES: usize = 512;

/// One file of the folder: its `/`-separated folder-relative path and its
/// exact bytes (base64 on the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderFile {
    pub path: String,
    #[serde(with = "base64_bytes")]
    pub bytes: Vec<u8>,
}

/// A decoded node, identified by the codec's stable key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodecNode {
    pub key: String,
    pub labels: Vec<String>,
    pub props: IndexMap<String, CypherValue>,
}

/// A decoded relationship between two node keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodecRel {
    #[serde(rename = "type")]
    pub rel_type: String,
    pub start: String,
    pub end: String,
    pub props: IndexMap<String, CypherValue>,
}

/// The graph a folder decodes into.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodecGraph {
    pub nodes: Vec<CodecNode>,
    pub rels: Vec<CodecRel>,
}

/// A node of the checkpoint cut: its engine id and, when it came from the
/// folder, its codec key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncodeNode {
    pub id: i64,
    pub key: Option<String>,
    pub labels: Vec<String>,
    pub props: IndexMap<String, CypherValue>,
}

/// A relationship of the checkpoint cut, between two node ids.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncodeRel {
    pub id: i64,
    #[serde(rename = "type")]
    pub rel_type: String,
    pub start: i64,
    pub end: i64,
    pub props: IndexMap<String, CypherValue>,
}

/// The whole graph the host asks a codec to encode.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncodeGraph {
    pub nodes: Vec<EncodeNode>,
    pub rels: Vec<EncodeRel>,
}

/// The key a node carries once the patch lands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeKey {
    pub id: i64,
    pub key: String,
}

/// A codec's answer to an encode: the full new bytes of every file to
/// write, the paths to delete, and the key of every node that had none or
/// whose key changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderPatch {
    pub writes: Vec<FolderFile>,
    pub deletes: Vec<String>,
    pub keys: Vec<NodeKey>,
}

/// Where a codec refuses a graph state its files cannot express
/// (ADR-0837 §1): the host gates commits by it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefusalPoint {
    /// The codec expresses every graph state: no commit is checked and
    /// no checkpoint refuses.
    Total,
    /// The codec refuses only at checkpoint: no commit is checked.
    Checkpoint,
    /// Every commit is checked against the codec before its WAL append.
    #[default]
    Commit,
}

impl RefusalPoint {
    pub fn is_commit(&self) -> bool {
        matches!(self, Self::Commit)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Total => "total",
            Self::Checkpoint => "checkpoint",
            Self::Commit => "commit",
        }
    }
}

/// What the commits since the last checkpoint leave of the elements they
/// wrote, as the store stands once the commit under check lands — the
/// input of a commit check (ADR-0837 §1). A node is written when a
/// commit created, deleted or changed it, or created, deleted or changed
/// a relationship at it; a deleted node took every relationship at it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphDelta {
    /// Every written node that still lives, with its engine id and its
    /// key (`None` for a node created since the last checkpoint).
    pub nodes: Vec<EncodeNode>,
    /// Every relationship that lives at a node of `nodes`.
    pub rels: Vec<EncodeRel>,
    /// The key of every node `rels` names that `nodes` does not carry:
    /// unwritten since the last checkpoint, so the folder holds it.
    pub endpoints: Vec<NodeKey>,
    /// The key of every written node that no longer lives and that the
    /// folder holds.
    pub deleted: Vec<NodeKey>,
}

/// A codec's answer to a commit check: admit the commit, or the paths of
/// the folder files it must read first. The host calls again with those
/// paths and the files among them the folder holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "answer",
    content = "paths",
    rename_all = "lowercase",
    deny_unknown_fields
)]
pub enum CheckAnswer {
    Admit,
    Need(Vec<String>),
}

/// The store's committed ontology document in its canonical JSON form,
/// resolved and validated by the host and handed only to a codec that
/// asks for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CodecOntology(pub serde_json::Value);

/// Why a codec refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodecErrorKind {
    /// A folder file the codec cannot read.
    Malformed,
    /// A graph state the codec cannot express in its files.
    Unsupported,
}

impl CodecErrorKind {
    pub const ALL: [Self; 2] = [Self::Malformed, Self::Unsupported];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::Unsupported => "unsupported",
        }
    }
}

/// A codec's refusal; the host fails closed on every one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodecError {
    pub kind: CodecErrorKind,
    pub message: String,
}

impl CodecError {
    pub fn malformed(message: impl Into<String>) -> Self {
        Self {
            kind: CodecErrorKind::Malformed,
            message: message.into(),
        }
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            kind: CodecErrorKind::Unsupported,
            message: message.into(),
        }
    }
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message)
    }
}

impl std::error::Error for CodecError {}

/// Why a folder codec call failed: the codec refused (a typed
/// [`CodecError`], its kind kept), or the call never reached a codec
/// answer — the transport to a codec process failed, timed out, or
/// carried an answer outside the protocol. The host fails closed on
/// both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderCodecError {
    Codec(CodecError),
    Transport(String),
}

impl fmt::Display for FolderCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(error) => error.fmt(f),
            Self::Transport(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for FolderCodecError {}

impl From<CodecError> for FolderCodecError {
    fn from(error: CodecError) -> Self {
        Self::Codec(error)
    }
}

mod base64_bytes {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests;
