//! A codec served through `relate-codec/1` in process.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use relate_model::folder_codec::{
    CheckAnswer, CodecInfo, CodecOntology, CodecRel, CodecSettings, CodecState, DecodeInput,
    Decoded, EncodeInput, Encoded, FolderCodec, FolderCodecError, FolderFile, GraphDelta,
};
use serde::de::DeserializeOwned;

use super::session::Session;
use super::{
    decode_response, CodecRequest, DecodeResult, EncodeResult, ImplicitKeysResult,
    InitializeResult, LegacyRelIdentitiesResult, SelectResult, MAX_CODEC_MESSAGE_BYTES,
};

/// A [`FolderCodec`] whose every call is framed, served by a child
/// session and decoded exactly as it would cross a codec child's stdio —
/// in memory, in process: what a codec answers through it is what the
/// host reads from it as a child, byte for byte.
pub struct Loopback<C> {
    info: CodecInfo,
    wire: Mutex<Wire<C>>,
}

struct Wire<C> {
    session: Session<C>,
    next_id: u64,
}

impl<C> fmt::Debug for Loopback<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Loopback")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

impl<C: FolderCodec> Loopback<C> {
    /// Run the `initialize` handshake carrying `settings`, the codec built
    /// by `open` from them, and keep the session for every later call.
    pub fn new(
        settings: &CodecSettings,
        open: impl FnOnce(&CodecSettings) -> Result<C, FolderCodecError> + Send + 'static,
    ) -> Result<Self, FolderCodecError> {
        let mut wire = Wire {
            session: Session::new(Box::new(open), MAX_CODEC_MESSAGE_BYTES),
            next_id: 1,
        };
        let initialized: InitializeResult = wire.call(CodecRequest::initialize(settings))?;
        Ok(Self {
            info: initialized.into_info()?,
            wire: Mutex::new(wire),
        })
    }

    fn call<T: DeserializeOwned>(&self, request: CodecRequest<'_>) -> Result<T, FolderCodecError> {
        self.wire
            .lock()
            .map_err(|_| FolderCodecError::Transport("the loopback session is poisoned".into()))?
            .call(request)
    }
}

impl<C: FolderCodec> Wire<C> {
    fn call<T: DeserializeOwned>(
        &mut self,
        request: CodecRequest<'_>,
    ) -> Result<T, FolderCodecError> {
        let id = self.next_id;
        self.next_id += 1;
        let line = request
            .to_line(id)
            .map_err(|e| FolderCodecError::Transport(e.to_string()))?;
        let mut answer = Vec::new();
        let served = self.session.answer(line.as_bytes(), &mut answer);
        match (answer.is_empty(), served) {
            (true, Err(error)) => Err(FolderCodecError::Transport(error.to_string())),
            _ => Ok(decode_response(answer.trim_ascii_end(), id)?),
        }
    }
}

impl<C: FolderCodec> FolderCodec for Loopback<C> {
    fn info(&self) -> &CodecInfo {
        &self.info
    }

    fn select(
        &self,
        paths: &[String],
        ontology: Option<&CodecOntology>,
    ) -> Result<Vec<String>, FolderCodecError> {
        self.call(CodecRequest::select(paths, ontology))
            .map(|selected: SelectResult| selected.paths)
    }

    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        self.call::<DecodeResult>(CodecRequest::decode(input))
            .map(Decoded::from)
    }

    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        self.call::<EncodeResult>(CodecRequest::encode(input))
            .map(Encoded::from)
    }

    fn check(
        &self,
        paths: &[String],
        files: &[FolderFile],
        delta: &GraphDelta,
        ontology: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        self.call(CodecRequest::check(paths, files, delta, ontology))
    }

    fn implicit_keys(
        &self,
        state: &CodecState,
    ) -> Result<BTreeMap<String, String>, FolderCodecError> {
        self.call(CodecRequest::implicit_keys(state))
            .map(|answer: ImplicitKeysResult| answer.keys)
    }

    fn legacy_rel_identities(
        &self,
        rels: &[CodecRel],
    ) -> Result<Vec<Option<String>>, FolderCodecError> {
        self.call(CodecRequest::legacy_rel_identities(rels))
            .map(|answer: LegacyRelIdentitiesResult| answer.identities)
    }
}
