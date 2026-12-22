#![forbid(unsafe_code)]

mod cache;
mod check;
mod csv;
mod declared;
mod decode;
mod encode;
mod keys;
mod lines;
mod mapping;
mod path;
mod rows;
mod table;

use std::fmt;
use std::sync::LazyLock;

use relate_model::folder_codec::{
    CheckAnswer, CodecError, CodecInfo, CodecOntology, CodecSettings, CodecState, DecodeInput,
    Decoded, EncodeInput, Encoded, FolderCodec, FolderCodecError, FolderFile, GraphDelta,
    RefusalPoint,
};

use crate::cache::{CodecCache, DEFAULT_FILE_CACHE_BYTES};
use crate::decode::{Model, Scope};
use crate::table::EXTENSIONS;

pub(crate) const NAME: &str = "storage-codec-structured";
pub(crate) const VERSION: &str = "0.1.0";

static INFO: LazyLock<CodecInfo> = LazyLock::new(|| CodecInfo {
    file_extensions: EXTENSIONS.iter().map(|(ext, _)| ext.to_string()).collect(),
    wants_ontology: true,
    refusal_point: RefusalPoint::Commit,
    walks_hidden_files: true,
    session_cache: true,
    ..CodecInfo::new(NAME, VERSION)
});

pub(crate) fn refuse(detail: impl std::fmt::Display) -> CodecError {
    CodecError::unsupported(detail.to_string())
}

pub fn info() -> &'static CodecInfo {
    &INFO
}

/// The `structured` folder codec.
pub struct StructuredCodec {
    cache: CodecCache,
}

impl fmt::Debug for StructuredCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StructuredCodec")
    }
}

impl Default for StructuredCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl StructuredCodec {
    /// Creates a `StructuredCodec` with default bounded caches.
    pub fn new() -> Self {
        Self {
            cache: CodecCache::new(DEFAULT_FILE_CACHE_BYTES),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_cache_cap(max_bytes: usize) -> Self {
        Self {
            cache: CodecCache::new(max_bytes),
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_stats(&self) -> (usize, usize) {
        self.cache.stats()
    }

    /// Opens the codec during the `initialize` handshake.
    pub fn open(settings: &CodecSettings) -> Result<Self, FolderCodecError> {
        match settings.0.keys().next() {
            Some(name) => Err(CodecError::malformed(format!(
                "the structured codec takes no settings, not '{name}'"
            ))
            .into()),
            None => Ok(Self::new()),
        }
    }
}

impl FolderCodec for StructuredCodec {
    fn info(&self) -> &CodecInfo {
        info()
    }

    fn select(
        &self,
        paths: &[String],
        ontology: Option<&CodecOntology>,
    ) -> Result<Vec<String>, FolderCodecError> {
        let compiled = self.cache.compile(ontology)?;
        Ok(paths
            .iter()
            .filter(|path| compiled.mapping.claims(path))
            .cloned()
            .collect())
    }

    fn decode(&self, input: DecodeInput<'_>) -> Result<Decoded, FolderCodecError> {
        let compiled = self.cache.compile(input.ontology)?;
        let sources = self.cache.sources(input.files, &compiled)?;
        Ok(Decoded {
            graph: Model::decode(&sources, &compiled.mapping, Scope::Folder)?
                .graph(&compiled.mapping),
            state: CodecState::default(),
        })
    }

    fn encode(&self, input: EncodeInput<'_>) -> Result<Encoded, FolderCodecError> {
        let compiled = self.cache.compile(input.ontology)?;
        Ok(Encoded {
            patch: encode::encode(
                input.files,
                input.graph,
                &compiled,
                Scope::Folder,
                &self.cache,
            )?,
            state: CodecState::default(),
        })
    }

    fn check(
        &self,
        paths: &[String],
        files: &[FolderFile],
        delta: &GraphDelta,
        ontology: Option<&CodecOntology>,
    ) -> Result<CheckAnswer, FolderCodecError> {
        let compiled = self.cache.compile(ontology)?;
        Ok(check::check(paths, files, delta, &compiled, &self.cache)?)
    }
}

#[cfg(test)]
mod tests;
