use std::sync::{Arc, OnceLock};

pub use relate_model::folder_codec::{
    is_codec_name, value_marker, CheckAnswer, CodecError, CodecErrorKind, CodecGraph, CodecInfo,
    CodecNode, CodecOntology, CodecPin, CodecProvider, CodecRel, CodecResolveError, CodecSettings,
    CodecState, DecodeInput, Decoded, EncodeGraph, EncodeInput, EncodeNode, EncodeRel, Encoded,
    ExistingFile, FolderCodec, FolderCodecError, FolderFile, FolderPatch, GraphDelta,
    IncrementalEncodeInput, IncrementalEncoded, IncrementalPrepare, IncrementalPrepareInput,
    NodeKey, RefusalPoint,
};
pub use relate_model::{CypherValue, IndexMap};
pub use relate_storage::{check_view_file_name, ViewNameRefusal};

use relate_storage::{DeclaredCodec, SnapshotCodecKind};

use crate::{Error, Result};

static PROVIDER: OnceLock<Arc<dyn CodecProvider>> = OnceLock::new();

#[cfg(not(target_arch = "wasm32"))]
const SURFACE: &str = "this process";
#[cfg(target_arch = "wasm32")]
const SURFACE: &str = "the wasm surface";

/// Install the process's folder codec provider, once, before the first
/// open that needs it: an open that supplies no codec resolves the codec
/// its store names — `relate.yaml`'s `folder.codec`, else, with no
/// snapshot codec requested, the codec its sidecar records — through it;
/// a requested snapshot codec the declared one does not open as refuses.
/// The built-in `markdown` codec never reaches the provider. A second
/// call keeps the installed provider and hands `provider` back. The wasm
/// build has no provider.
///
/// ```
/// use std::sync::Arc;
/// use relate::folder_codec::{
///     set_codec_provider, CodecPin, CodecProvider, CodecResolveError, CodecSettings,
///     FolderCodec,
/// };
///
/// #[derive(Debug)]
/// struct NoCodecs;
///
/// impl CodecProvider for NoCodecs {
///     fn resolve(
///         &self,
///         name: &str,
///         _pin: &CodecPin,
///         _settings: &CodecSettings,
///     ) -> Result<Arc<dyn FolderCodec>, CodecResolveError> {
///         Err(CodecResolveError::Unavailable { name: name.to_string() })
///     }
/// }
///
/// assert!(set_codec_provider(Arc::new(NoCodecs)).is_ok());
/// assert!(set_codec_provider(Arc::new(NoCodecs)).is_err());
/// ```
#[cfg(not(target_arch = "wasm32"))]
pub fn set_codec_provider(
    provider: Arc<dyn CodecProvider>,
) -> std::result::Result<(), Arc<dyn CodecProvider>> {
    PROVIDER.set(provider)
}

/// What the store's named codec selects for an open.
pub(crate) enum StoreCodec {
    /// The open's own request, or the store's evidence, decides.
    Unnamed,
    /// A built-in snapshot codec the store names.
    Builtin(SnapshotCodecKind),
    /// The codec the provider resolved.
    Resolved(Arc<dyn FolderCodec>),
}

/// [`resolve_with`] through the installed provider.
pub(crate) fn resolve_store_codec(
    supplied: Option<&Arc<dyn FolderCodec>>,
    requested: Option<SnapshotCodecKind>,
    declared: Option<&DeclaredCodec>,
    recorded: impl FnOnce() -> Result<Option<String>>,
) -> Result<StoreCodec> {
    let provider = PROVIDER.get().map(|provider| &**provider);
    resolve_with(provider, supplied, requested, declared, recorded)
}

/// A supplied codec must carry the declared name and meet its pin, and a
/// requested snapshot codec must be the one the declared codec opens as
/// (the folder kind for a codec the provider resolves); then the declared
/// codec, else — with nothing requested — the recorded one, resolves:
/// built-ins first, then through `provider`.
fn resolve_with(
    provider: Option<&dyn CodecProvider>,
    supplied: Option<&Arc<dyn FolderCodec>>,
    requested: Option<SnapshotCodecKind>,
    declared: Option<&DeclaredCodec>,
    recorded: impl FnOnce() -> Result<Option<String>>,
) -> Result<StoreCodec> {
    if let Some(codec) = supplied {
        if let Some(declared) = declared {
            admit(declared.name(), declared.pin(), codec.info())?;
        }
        return Ok(StoreCodec::Unnamed);
    }
    let Some(declared) = declared else {
        if requested.is_some() {
            return Ok(StoreCodec::Unnamed);
        }
        return match recorded()? {
            Some(name) if SnapshotCodecKind::builtin_named(&name).is_none() => {
                provided(provider, &name, &CodecPin::default()).map(StoreCodec::Resolved)
            }
            _ => Ok(StoreCodec::Unnamed),
        };
    };
    if let Some(requested) = requested {
        if requested != declared.builtin().unwrap_or(SnapshotCodecKind::Folder) {
            return Err(Error::CodecUnresolved(CodecResolveError::Mismatch {
                name: declared.name().to_string(),
                supplied: requested.as_str().to_string(),
            }));
        }
    }
    let recorded = recorded()?;
    if let Some(recorded) = recorded.filter(|recorded| recorded != declared.name()) {
        return Err(Error::CodecUnresolved(
            CodecResolveError::RecordedMismatch {
                name: declared.name().to_string(),
                recorded,
            },
        ));
    }
    match declared.builtin() {
        Some(kind) => Ok(StoreCodec::Builtin(kind)),
        None => provided(provider, declared.name(), declared.pin()).map(StoreCodec::Resolved),
    }
}

fn provided(
    provider: Option<&dyn CodecProvider>,
    name: &str,
    pin: &CodecPin,
) -> Result<Arc<dyn FolderCodec>> {
    let provider = provider.ok_or_else(|| {
        Error::CodecUnresolved(CodecResolveError::NoProvider {
            name: name.to_string(),
            surface: SURFACE.to_string(),
        })
    })?;
    let codec = provider
        .resolve(name, pin, &CodecSettings::default())
        .map_err(Error::CodecUnresolved)?;
    admit(name, pin, codec.info())?;
    Ok(codec)
}

/// The one admission of a supplied codec's name to an open (ADR-0834
/// §2): the grammar a sidecar's reader holds its `codec_name` to
/// ([`is_codec_name`]), and no built-in snapshot codec's name but the
/// markdown codec's exact `markdown` — a sidecar records the name, and
/// the store's reopen must resolve it back to this codec, not refuse it
/// or reach a built-in. A resolved codec needs no second look: [`admit`]
/// holds it to the declared or recorded name, which `relate.yaml`'s parse
/// and the sidecar's reader already held to this rule.
pub(crate) fn check_name(info: &CodecInfo) -> Result<()> {
    let builtin = SnapshotCodecKind::builtin_named(&info.name);
    let markdown = SnapshotCodecKind::Markdown;
    if is_codec_name(&info.name)
        && builtin.is_none_or(|kind| kind == markdown && info.name == markdown.as_str())
    {
        return Ok(());
    }
    Err(Error::CodecUnresolved(CodecResolveError::InvalidName {
        name: info.name.clone(),
    }))
}

fn admit(name: &str, pin: &CodecPin, info: &CodecInfo) -> Result<()> {
    if info.name != name {
        return Err(Error::CodecUnresolved(CodecResolveError::Mismatch {
            name: name.to_string(),
            supplied: info.name.clone(),
        }));
    }
    pin.check_version(name, &info.version)
        .map_err(Error::CodecUnresolved)
}

#[cfg(test)]
mod tests;
