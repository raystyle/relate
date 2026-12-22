//! The folder codec wire (ADR-0834): JSON-RPC 2.0 over stdio, one request
//! per line, the host the client and the codec child the server.
//!
//! Seven methods: `initialize` (the protocol handshake, carrying the
//! codec's settings and answering its [`CodecInfo`]), `select` (the
//! walked folder paths to the ones the codec reads, ADR-0863), `decode`
//! (folder files to a keyed graph), `encode` (the original files plus the
//! checkpoint cut to a [`FolderPatch`]), `check` (a commit's pending
//! [`GraphDelta`] to a [`CheckAnswer`], ADR-0837 §1), and the two optional
//! ones (ADR-0877): `implicitKeys` (the label → key-property pairs the
//! codec's state names unique) and `legacyRelIdentities` (the identity an
//! older engine recorded each relationship's id under). A child that does
//! not serve an optional method answers it `-32601` (method not found),
//! which the host reads as the method's empty answer. The exchange types
//! are `relate_model::folder_codec`'s; a codec's refusal rides a JSON-RPC
//! error whose code names its [`CodecErrorKind`]. A codec that answers
//! `wantsOntology` receives the store's [`CodecOntology`] on every
//! `select`, `decode`, `encode` and `check`; the member is absent
//! otherwise. A codec's own state (ADR-0877) rides `decode` and `encode`
//! both ways, absent while empty; `decode` carries the store's
//! value-encoding marker and `encode` the vector-indexed properties, the
//! latter absent while empty.
//!
//! Host side: [`CodecRequest`]'s constructors build a call from a
//! [`FolderCodec`] method's inputs, [`CodecRequest::to_line`] writes it,
//! and [`decode_response`] reads its typed answer. Child side: [`serve`]
//! is a codec child's whole `main` over any [`FolderCodec`]; [`Loopback`]
//! runs one through the same framing in process. Both directions write
//! every line through one encoder under [`MAX_CODEC_MESSAGE_BYTES`]: a
//! frame that does not encode, or encodes past the cap, is a typed
//! [`OutgoingLineError`], never a panic or an oversized line.

use std::borrow::Cow;
use std::fmt;
use std::io::{self, Write};

#[cfg(doc)]
use relate_model::folder_codec::{CheckAnswer, CodecInfo, FolderCodec, FolderPatch};
use relate_model::folder_codec::{
    CodecError, CodecErrorKind, CodecOntology, CodecRel, CodecSettings, CodecState, DecodeInput,
    EncodeInput, FolderCodecError, FolderFile, GraphDelta,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::Value;

use crate::jsonrpc::{
    Response, ResponseError, RpcError, INVALID_PARAMS, JSONRPC_VERSION, METHOD_NOT_FOUND,
};

mod cache;
mod loopback;
mod params;
mod session;
mod wire;

pub use cache::{BoundedLru, CacheKey, DEFAULT_SESSION_CACHE_BYTES};
pub use loopback::Loopback;
pub use params::{
    CheckParams, DecodeParams, DecodeResult, EncodeParams, EncodeResult, ImplicitKeysParams,
    ImplicitKeysResult, InitializeParams, InitializeResult, LegacyRelIdentitiesParams,
    LegacyRelIdentitiesResult, SelectParams, SelectResult,
};
pub use session::serve;
pub use wire::{
    bytes_sha256, ontology_digest, ontology_sha256, CachedFileRef, WireFile, WireOntology,
};

/// The protocol both sides name in the `initialize` handshake.
pub const CODEC_PROTOCOL: &str = "relate-codec/1";

/// The most bytes one wire line may carry, in either direction.
pub const MAX_CODEC_MESSAGE_BYTES: u64 = 256 * 1024 * 1024;

/// The most JSON values one codec answer may carry — the host's decoded
/// memory bound beside [`MAX_CODEC_MESSAGE_BYTES`]'s byte bound. A graph
/// value decodes straight from the line, never through a JSON tree, but a
/// decoded value is still far larger than its spelling: a value can take
/// two bytes of the line (`0,`) and a decoded `CypherValue` is 128 bytes.
/// One value per 8 bytes of the cap — about what even a terse realistic
/// graph's keys, labels and texts spell, so such a graph meets the budget
/// at about the byte cap — bounds the worst case, a dense list, at about
/// 33.5 million values: about 4 GiB of decoded values, up to twice that
/// while the list's buffer grows.
pub const MAX_CODEC_ANSWER_VALUES: u64 = MAX_CODEC_MESSAGE_BYTES / 8;

const CODEC_MALFORMED: i64 = -32001;
const CODEC_UNSUPPORTED: i64 = -32002;
/// JSON-RPC error code when a `sessionCache` child lacks a referenced file or ontology.
pub const CODEC_CACHE_MISS: i64 = -32003;

/// The wire's seven methods; [`Self::as_str`] is the one table of their
/// names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecMethod {
    Initialize,
    Select,
    Decode,
    Encode,
    Check,
    ImplicitKeys,
    LegacyRelIdentities,
}

impl CodecMethod {
    pub const ALL: [Self; 7] = [
        Self::Initialize,
        Self::Select,
        Self::Decode,
        Self::Encode,
        Self::Check,
        Self::ImplicitKeys,
        Self::LegacyRelIdentities,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Initialize => "initialize",
            Self::Select => "select",
            Self::Decode => "decode",
            Self::Encode => "encode",
            Self::Check => "check",
            Self::ImplicitKeys => "implicitKeys",
            Self::LegacyRelIdentities => "legacyRelIdentities",
        }
    }

    /// Whether a child may leave the method unserved, answering `-32601`
    /// for the host to read as the method's empty answer.
    pub fn is_optional(self) -> bool {
        matches!(self, Self::ImplicitKeys | Self::LegacyRelIdentities)
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|method| method.as_str() == name)
    }
}

/// One typed codec request: its `params` by method. The JSON-RPC
/// `method` is [`Self::method`]'s name ([`CodecMethod::as_str`]); the
/// variant serializes as its params alone.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum CodecRequest<'a> {
    Initialize(InitializeParams<'a>),
    Select(SelectParams<'a>),
    Decode(DecodeParams<'a>),
    Encode(EncodeParams<'a>),
    Check(CheckParams<'a>),
    ImplicitKeys(ImplicitKeysParams<'a>),
    LegacyRelIdentities(LegacyRelIdentitiesParams<'a>),
}

#[derive(Serialize)]
struct RequestFrame<'r, 'a> {
    jsonrpc: &'static str,
    id: u64,
    method: &'static str,
    params: &'r CodecRequest<'a>,
}

impl<'a> CodecRequest<'a> {
    /// The `initialize` request this host speaks, carrying `settings`.
    pub fn initialize(settings: &'a CodecSettings) -> Self {
        Self::Initialize(InitializeParams {
            protocol: CODEC_PROTOCOL.to_string(),
            settings: Cow::Borrowed(settings),
        })
    }

    /// [`FolderCodec::select`]'s call.
    pub fn select(paths: &'a [String], ontology: Option<&'a CodecOntology>) -> Self {
        Self::Select(SelectParams {
            paths: Cow::Borrowed(paths),
            ontology: WireOntology::from_option(ontology),
        })
    }

    /// [`FolderCodec::decode`]'s call: every member of its input rides.
    pub fn decode(input: DecodeInput<'a>) -> Self {
        Self::Decode(DecodeParams {
            files: input.files.iter().map(WireFile::inline).collect(),
            ontology: WireOntology::from_option(input.ontology),
            state: Cow::Borrowed(input.state),
            value_encoding: input.value_encoding,
        })
    }

    /// [`FolderCodec::encode`]'s call: every member of its input rides.
    pub fn encode(input: EncodeInput<'a>) -> Self {
        Self::Encode(EncodeParams {
            files: input.files.iter().map(WireFile::inline).collect(),
            graph: Cow::Borrowed(input.graph),
            ontology: WireOntology::from_option(input.ontology),
            state: Cow::Borrowed(input.state),
            vector_properties: Cow::Borrowed(input.vector_properties),
        })
    }

    /// [`FolderCodec::check`]'s call.
    pub fn check(
        paths: &'a [String],
        files: &'a [FolderFile],
        delta: &'a GraphDelta,
        ontology: Option<&'a CodecOntology>,
    ) -> Self {
        Self::Check(CheckParams {
            paths: Cow::Borrowed(paths),
            files: files.iter().map(WireFile::inline).collect(),
            delta: Cow::Borrowed(delta),
            ontology: WireOntology::from_option(ontology),
        })
    }

    /// [`FolderCodec::implicit_keys`]'s call.
    pub fn implicit_keys(state: &'a CodecState) -> Self {
        Self::ImplicitKeys(ImplicitKeysParams {
            state: Cow::Borrowed(state),
        })
    }

    /// [`FolderCodec::legacy_rel_identities`]'s call.
    pub fn legacy_rel_identities(rels: &'a [CodecRel]) -> Self {
        Self::LegacyRelIdentities(LegacyRelIdentitiesParams {
            rels: Cow::Borrowed(rels),
        })
    }

    pub fn method(&self) -> CodecMethod {
        match self {
            Self::Initialize(_) => CodecMethod::Initialize,
            Self::Select(_) => CodecMethod::Select,
            Self::Decode(_) => CodecMethod::Decode,
            Self::Encode(_) => CodecMethod::Encode,
            Self::Check(_) => CodecMethod::Check,
            Self::ImplicitKeys(_) => CodecMethod::ImplicitKeys,
            Self::LegacyRelIdentities(_) => CodecMethod::LegacyRelIdentities,
        }
    }

    /// This request as one wire line (no terminator) under
    /// [`MAX_CODEC_MESSAGE_BYTES`], serialized without copying the files.
    /// A graph value the wire cannot carry, or a line past the cap, is
    /// an [`OutgoingLineError`].
    pub fn to_line(&self, id: u64) -> Result<String, OutgoingLineError> {
        capped_line(
            &RequestFrame {
                jsonrpc: JSONRPC_VERSION,
                id,
                method: self.method().as_str(),
                params: self,
            },
            MAX_CODEC_MESSAGE_BYTES,
        )
    }
}

/// Why an outgoing wire line could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutgoingLineError {
    /// The frame does not encode as JSON (a value the wire cannot carry).
    Unencodable { detail: String },
    /// The encoded line is past the message cap; encoding stopped there.
    TooLarge { cap: u64 },
}

impl fmt::Display for OutgoingLineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unencodable { detail } => write!(f, "the message does not encode: {detail}"),
            Self::TooLarge { cap } => {
                write!(f, "the message exceeds the {cap}-byte message cap")
            }
        }
    }
}

impl std::error::Error for OutgoingLineError {}

/// One outgoing wire line under `cap` — the one encoder the host's
/// requests and the child's answers both write through. Encoding stops at
/// the first byte past the cap, so a frame past it never lands in memory
/// whole.
fn capped_line<T: Serialize>(frame: &T, cap: u64) -> Result<String, OutgoingLineError> {
    let mut out = CappedBuffer {
        bytes: Vec::new(),
        cap,
        exceeded: false,
    };
    match serde_json::to_writer(&mut out, frame) {
        Ok(()) => Ok(String::from_utf8(out.bytes).expect("serde_json writes UTF-8")),
        Err(_) if out.exceeded => Err(OutgoingLineError::TooLarge { cap }),
        Err(e) => Err(OutgoingLineError::Unencodable {
            detail: e.to_string(),
        }),
    }
}

/// The buffer [`capped_line`] encodes into: a write that would carry it
/// past `cap` fails and marks it `exceeded`.
struct CappedBuffer {
    bytes: Vec<u8>,
    cap: u64,
    exceeded: bool,
}

impl Write for CappedBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() as u64 + buf.len() as u64 > self.cap {
            self.exceeded = true;
            return Err(io::Error::other("the line is past the message cap"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl CodecRequest<'static> {
    /// The typed request a JSON-RPC `method` and `params` carry, the
    /// params read straight from their slice of the line.
    pub(crate) fn from_parts(method: &str, params: Option<&RawValue>) -> Result<Self, RpcError> {
        let Some(method) = CodecMethod::parse(method) else {
            return Err(RpcError {
                code: METHOD_NOT_FOUND,
                message: format!("unknown codec method '{method}'"),
            });
        };
        let invalid = |detail: String| RpcError {
            code: INVALID_PARAMS,
            message: format!("invalid {} params: {detail}", method.as_str()),
        };
        let params = params
            .ok_or_else(|| invalid("params are required".to_string()))?
            .get();
        match method {
            CodecMethod::Initialize => serde_json::from_str(params).map(Self::Initialize),
            CodecMethod::Select => serde_json::from_str(params).map(Self::Select),
            CodecMethod::Decode => serde_json::from_str(params).map(Self::Decode),
            CodecMethod::Encode => serde_json::from_str(params).map(Self::Encode),
            CodecMethod::Check => serde_json::from_str(params).map(Self::Check),
            CodecMethod::ImplicitKeys => serde_json::from_str(params).map(Self::ImplicitKeys),
            CodecMethod::LegacyRelIdentities => {
                serde_json::from_str(params).map(Self::LegacyRelIdentities)
            }
        }
        .map_err(|e| invalid(e.to_string()))
    }
}

/// Why the host could not take a codec's answer.
#[derive(Debug, Clone, PartialEq)]
pub enum CodecWireError {
    /// The line is not a JSON-RPC 2.0 response carrying the expected result.
    Malformed { detail: String },
    /// The response answered another id.
    IdMismatch { expected: u64, got: Value },
    /// The codec refused the call.
    Codec(CodecError),
    /// The child lacked a referenced cached file or ontology (`-32003`).
    CacheMiss { message: String },
    /// A JSON-RPC error that is not a codec refusal.
    Rpc(RpcError),
    /// The codec speaks another protocol than [`CODEC_PROTOCOL`].
    ProtocolMismatch { spoke: String },
    /// The answer carries more JSON values than the decode admits
    /// ([`MAX_CODEC_ANSWER_VALUES`]); `values` is the line's upper bound.
    TooManyValues { values: u64, budget: u64 },
}

impl fmt::Display for CodecWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed { detail } => write!(f, "malformed codec response: {detail}"),
            Self::IdMismatch { expected, got } => write!(
                f,
                "the codec answered id {got}, but the host sent id {expected}"
            ),
            Self::Codec(error) => write!(f, "the codec refused: {error}"),
            Self::CacheMiss { message } => write!(f, "codec session cache miss: {message}"),
            Self::Rpc(error) => write!(
                f,
                "the codec answered error {}: {}",
                error.code, error.message
            ),
            Self::ProtocolMismatch { spoke } => write!(
                f,
                "the codec speaks protocol '{spoke}'; this host speaks '{CODEC_PROTOCOL}'"
            ),
            Self::TooManyValues { values, budget } => write!(
                f,
                "the codec's answer carries up to {values} JSON values, past the {budget}-value \
                 decode budget"
            ),
        }
    }
}

impl std::error::Error for CodecWireError {}

fn error_code(kind: CodecErrorKind) -> i64 {
    match kind {
        CodecErrorKind::Malformed => CODEC_MALFORMED,
        CodecErrorKind::Unsupported => CODEC_UNSUPPORTED,
    }
}

fn error_kind(code: i64) -> Option<CodecErrorKind> {
    CodecErrorKind::ALL
        .into_iter()
        .find(|kind| error_code(*kind) == code)
}

/// Decode the codec's answer to request `id` as `T`: [`InitializeResult`],
/// [`SelectResult`], [`DecodeResult`], [`EncodeResult`], [`CheckAnswer`],
/// [`ImplicitKeysResult`] or [`LegacyRelIdentitiesResult`].
/// Every value reads typed straight from the line, never through a JSON
/// tree; a line past [`MAX_CODEC_ANSWER_VALUES`] is refused before any
/// decode.
pub fn decode_response<T: DeserializeOwned>(line: &[u8], id: u64) -> Result<T, CodecWireError> {
    decode_response_within(line, id, MAX_CODEC_ANSWER_VALUES)
}

/// [`decode_response`] under a decode budget of `budget` values.
fn decode_response_within<T: DeserializeOwned>(
    line: &[u8],
    id: u64,
    budget: u64,
) -> Result<T, CodecWireError> {
    let values = json_values_bound(line);
    if values > budget {
        return Err(CodecWireError::TooManyValues { values, budget });
    }
    let malformed = |detail: String| CodecWireError::Malformed { detail };
    let response: Response<T> =
        serde_json::from_slice(line).map_err(|e| malformed(e.to_string()))?;
    if response.id != id {
        return Err(CodecWireError::IdMismatch {
            expected: id,
            got: response.id,
        });
    }
    match response.into_result() {
        Ok(result) => Ok(result),
        Err(ResponseError::Shape(detail)) => Err(malformed(detail)),
        Err(ResponseError::Rpc(error)) => Err(match error_kind(error.code) {
            Some(kind) => CodecWireError::Codec(CodecError {
                kind,
                message: error.message,
            }),
            None if error.code == CODEC_CACHE_MISS => CodecWireError::CacheMiss {
                message: error.message,
            },
            None => CodecWireError::Rpc(error),
        }),
    }
}

/// An upper bound on the JSON values `line` decodes to, without decoding
/// it: every value but the root is introduced by a structural byte outside
/// a string — an array's `[` or `,`, an object's `{`, `,` or `:` (a key
/// and its value) — so their count plus one bounds the values; an empty
/// container over-counts by one. One pass, no allocation.
fn json_values_bound(line: &[u8]) -> u64 {
    #[derive(Clone, Copy)]
    enum Scan {
        Outside,
        InString,
        Escaped,
    }

    let mut values = 1;
    let mut state = Scan::Outside;
    for &byte in line {
        state = match (state, byte) {
            (Scan::Outside, b'"') => Scan::InString,
            (Scan::Outside, b'[' | b'{' | b',' | b':') => {
                values += 1;
                Scan::Outside
            }
            (Scan::Outside, _) => Scan::Outside,
            (Scan::InString, b'\\') => Scan::Escaped,
            (Scan::InString, b'"') => Scan::Outside,
            (Scan::InString, _) => Scan::InString,
            (Scan::Escaped, _) => Scan::InString,
        };
    }
    values
}

impl From<CodecWireError> for FolderCodecError {
    /// A codec refusal stays typed; every other failure is the
    /// transport's.
    fn from(error: CodecWireError) -> Self {
        match error {
            CodecWireError::Codec(refusal) => Self::Codec(refusal),
            other => Self::Transport(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests;
