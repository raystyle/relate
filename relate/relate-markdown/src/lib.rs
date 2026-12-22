//! Markdown vault document grammar for the markdown snapshot codec
//! (ADR-0406).
//!
//! A vault node is one markdown file, `<vault>/<Label>/<key>.md`, whose
//! YAML frontmatter carries the node's properties and its outgoing
//! relationship links (a key is a link list iff it names a relationship
//! type in the caller's vocabulary — classification is schema-driven,
//! never shape-sniffed) and whose body is the text of the node's ordered
//! body properties (ADR-0460): the first present one renders bare, each
//! subsequent one as a `## <property>` section — `["body"]`, the bare
//! single property, when nothing is configured.
//! The layout targets OKF v0.2 and stays Obsidian-native: `type` is the
//! one required frontmatter key, wikilinks `[[Label/<key>]]` resolve in
//! Obsidian's graph view, reserved view files (`index.md`, `log.md`)
//! are never concept nodes.
//!
//! This crate is the pure grammar: values move as the engine's
//! canonical tagged JSON values (`relate_model::serde_value`), so
//! the storage codec converts properties once and this crate never
//! re-derives the value vocabulary. It is deliberately dependency-light
//! (`relate-core` for the shared `Error`, `serde_json` for values,
//! `saphyr-parser` for YAML): the VFS, the WAL and the graph stay in
//! `relate-storage`.
//!
//! Determinism is part of the format contract (ADR-0406 §2): the same
//! graph always renders byte-identical files — frontmatter keys in a
//! fixed order, relationship entries sorted and deduplicated (set
//! semantics).
//!
//! ```
//! use relate_markdown::{parse_link, LinkEntry, NodeDoc};
//! use serde_json::Value;
//! use std::collections::{BTreeMap, BTreeSet};
//!
//! let rel_types = BTreeSet::from(["KNOWS".to_string()]);
//! // The label's ordered body-property list (ADR-0460); `["body"]` is
//! // the default single-property form.
//! let body_props = vec!["body".to_string()];
//! let doc = NodeDoc {
//!     primary_label: "Person".into(),
//!     extra_labels: vec![],
//!     properties: BTreeMap::from([
//!         ("name".to_string(), Value::String("Ada".into())),
//!         ("body".to_string(), Value::String("Analytical engine pioneer.".into())),
//!     ]),
//!     links: BTreeMap::from([(
//!         "KNOWS".to_string(),
//!         vec![LinkEntry {
//!             target: parse_link("[[Person/Grace]]").unwrap(),
//!             properties: BTreeMap::from([(
//!                 "since".to_string(),
//!                 Value::Number(2020.into()),
//!             )]),
//!         }],
//!     )]),
//! };
//! let text = relate_markdown::render_node_doc(&doc, &rel_types, &body_props).unwrap();
//! assert!(text.starts_with("---\ntype: Person\nname: Ada\nKNOWS:\n"));
//! assert!(text.contains("  - since: 2020\n    target: \"[[Person/Grace]]\"\n"));
//! assert!(text.ends_with("Analytical engine pioneer.\n"));
//!
//! let parsed = relate_markdown::parse_node_doc(
//!     "Person", "Person/Ada.md", &text, &rel_types, &body_props,
//! ).unwrap();
//! assert_eq!(parsed, doc);
//! ```

#![forbid(unsafe_code)]

mod body;
mod doc;
mod link;
mod name;
mod yaml;
/// The YAML 1.2 core-schema scalar toolkit (ADR-0406, ADR-0837).
pub mod yaml_scalar;

use relate_core::Error;
use relate_model::folder_codec::CodecError;

/// The markdown folder codec's name: the codec its refusals name and the
/// sidecar records.
pub const CODEC_NAME: &str = "markdown";

/// The crate's one refusal policy — every grammar module reports a vault
/// it cannot read through this helper, as the markdown folder codec's
/// typed refusal (`folder codec 'markdown': malformed: …`); the storage
/// codec reports through it too, so the shape has one home across both
/// crates. The YAML module keeps its own prefix: its grammar also reads
/// the store config file, which is no codec's.
pub fn vault_error(message: impl Into<String>) -> Error {
    Error::codec_refused(CODEC_NAME, CodecError::malformed(message))
}

/// A graph state the markdown codec cannot write, as its typed refusal
/// (`folder codec 'markdown': unsupported: …`).
pub fn vault_unsupported(message: impl Into<String>) -> Error {
    Error::codec_refused(CODEC_NAME, CodecError::unsupported(message))
}

// The public surface is exactly what the single consumer
// (relate-storage's markdown codec) imports, plus the doctest's
// entry points (`parse_node_doc`, the only item without a storage
// caller); nothing is exported speculatively. Audited: every other
// item below has a storage caller. `yaml_scalar` is the one module the
// YAML span kit (`relate-codec-yaml`) links besides.
pub use body::BODY_KEY;
pub use doc::{
    canonical_props_json, is_reserved_view_file_name, parse_node_doc, parse_node_doc_root,
    render_node_doc, validate_body_properties, LinkEntry, NodeDoc, INDEX_VIEW, KEY_TARGET,
    LOG_VIEW,
};
pub use link::{parse_link, LinkTarget};
pub use name::{compose, fold_case, sanitize_label, sanitize_name_path};
pub use yaml::{
    parse_frontmatter, parse_yaml_document, parse_yaml_value, split_frontmatter, YamlDocument,
};

/// The one body-property-list constructor the crate's test modules
/// share (the body and doc suites both build lists from name slices).
#[cfg(test)]
pub(crate) fn body_props(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// The C0 control characters (U+0000–U+001F) plus DEL (U+007F) — exactly
/// `char::is_ascii_control`, kept for callers of the published crate.
pub fn is_c0_del(ch: char) -> bool {
    ch.is_ascii_control()
}
