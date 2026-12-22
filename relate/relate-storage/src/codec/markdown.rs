//! The built-in markdown vault codec (ADR-0406, ADR-0877): the codec is
//! its own crate, `relate-codec-markdown`, served by the folder host
//! ([`super::folder`]) like any folder codec; this module is the
//! storage layer's link to it — the open-time body configuration's
//! carrier and the recorded configuration's reader.

use std::sync::Arc;

pub use relate_codec_markdown::MarkdownBodyProperties;
use relate_codec_markdown::MarkdownCodec;
#[cfg(test)]
use relate_codec_markdown::{MarkdownRecord, VAULT_LABEL};
#[cfg(test)]
use relate_core::Error;
use relate_core::Result;

use super::folder::FolderOpen;
use crate::StoreTarget;

/// A markdown vault's folder open over the built-in markdown codec, with
/// the open's explicit body-property configuration (ADR-0460) when it
/// carried one.
pub(crate) fn builtin(bodies: Option<MarkdownBodyProperties>) -> FolderOpen {
    FolderOpen::new(Arc::new(MarkdownCodec::new(bodies)))
}

/// The recorded body-property configuration of an existing markdown
/// store (ADR-0460): the sidecar's `bodies` key, the default form when
/// the store has none (or is not a markdown store). The clone/publish
/// path consults it so a markdown→markdown copy keeps the source's
/// layout when the caller passes no explicit configuration.
pub fn recorded_body_properties(target: &StoreTarget) -> Result<MarkdownBodyProperties> {
    Ok(match super::sidecar::read_manifest_core(target)? {
        Some(manifest) => MarkdownBodyProperties::recorded(&manifest.state)?,
        None => MarkdownBodyProperties::default(),
    })
}

#[cfg(test)]
mod tests;
