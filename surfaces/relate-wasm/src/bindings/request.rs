//! Page open-request parsing and OPFS preparation seam for [`super::RelateDb`].

use std::sync::Arc;

use relate::{OpenMode, OpenOptions, PreviewFeatures, PreviewWarning};
use wasm_bindgen::prelude::*;

use super::{json_text_from_js, to_js_err};
use crate::open_options::JsOpenOptions;
use crate::opfs::OpfsVfs;

pub(super) struct OpenRequest {
    pub(super) options: OpenOptions,
    pub(super) preview_warnings: Vec<PreviewWarning>,
}

#[cfg(test)]
impl OpenRequest {
    pub(super) fn from_options(options: OpenOptions) -> Self {
        Self {
            options,
            preview_warnings: Vec::new(),
        }
    }
}

pub(super) fn requested_mode(read_only: Option<bool>) -> OpenMode {
    if read_only.unwrap_or(false) {
        OpenMode::ReadOnly
    } else {
        OpenMode::Writable
    }
}

pub(super) fn open_options(
    mode: OpenMode,
    preview: Option<String>,
    knobs: Option<JsValue>,
) -> Result<OpenRequest, JsError> {
    let parsed_preview = PreviewFeatures::parse_optional("preview", preview.as_deref());
    let knobs = json_text_from_js(knobs, "RelateDb options").map_err(to_js_err)?;
    let options = JsOpenOptions::parse(knobs.as_deref())
        .map_err(to_js_err)?
        .into_options(mode, parsed_preview.features());
    Ok(OpenRequest {
        options,
        preview_warnings: parsed_preview.warnings().to_vec(),
    })
}

/// The prepare head every OPFS-opening verb shares: the page's request
/// resolves first so a bad option refuses before OPFS is touched (while an
/// unrecognized preview name warns via `console.warn` and is ignored),
/// the `opfs://name` URI is validated next, and the slot pool is prepared last.
pub(super) async fn prepared_opfs(
    uri: &str,
    mode: OpenMode,
    preview: Option<String>,
    options: Option<JsValue>,
) -> Result<(OpenRequest, Arc<OpfsVfs>), JsError> {
    let request = open_options(mode, preview, options)?;
    let name = opfs_name(uri)?;
    let vfs = OpfsVfs::prepare(&name).await.map_err(to_js_err)?;
    Ok((request, vfs))
}

fn opfs_name(uri: &str) -> Result<String, JsError> {
    let Some(name) = uri.strip_prefix("opfs://") else {
        return Err(JsError::new(
            "OPFS open requires an opfs://name URI; use new RelateDb() for :memory:",
        ));
    };
    if !(1..=64).contains(&name.len())
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(JsError::new(
            "OPFS name must be 1-64 characters from [A-Za-z0-9_-]",
        ));
    }
    Ok(name.to_string())
}
