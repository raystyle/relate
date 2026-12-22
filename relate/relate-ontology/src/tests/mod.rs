//! Test-only helpers shared by the crate's unit-test modules.
//!
//! Integration tests compile as separate crates and cannot reach these; the
//! acceptance suite keeps its own local header helper in
//! `tests/acceptance/support.rs` (the crate boundary requires it).

use ontology_graph_spec::model::GraphModel;

use crate::parse_ontology_document;
use crate::spec::PINNED_SCHEMA_URI;

/// One spec-shape document's text: the required header fields with
/// `id`, then `rest` (a leading-comma JSON body) — the one document
/// spelling every unit-test document builds through, so no test
/// re-states the header.
pub(crate) fn document(id: &str, rest: &str) -> String {
    format!(r#"{{"schema":"{PINNED_SCHEMA_URI}","version":"1","id":"{id}"{rest}}}"#)
}

/// Parse and validate a spec-shape document whose root body is `rest`
/// (a leading-comma JSON fragment), with the three required header
/// fields filled in.
pub(crate) fn doc(rest: &str) -> GraphModel {
    let text = document("test", rest);
    parse_ontology_document(text.as_bytes())
        .unwrap_or_else(|e| panic!("test document validates: {e}\n{text}"))
}

/// The canonicalize path's refusal text — the one read the envelope
/// tests share, panicking when the document canonicalizes instead —
/// mirroring the acceptance suite's `support::refused` over the typed
/// path.
pub(crate) fn refused(document: &str) -> String {
    crate::canonicalize_ontology_document(document.as_bytes())
        .err()
        .map(|err| err.to_string())
        .unwrap_or_else(|| panic!("the document is refused:\n{document}"))
}
