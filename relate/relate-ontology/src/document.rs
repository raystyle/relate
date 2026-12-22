//! The typed document path (ADR-0744 §4): [`parse_ontology_document`]
//! — the fail-fast reader the facade's `Database::commit_ontology_set`
//! and the markdown vault's committed-file gate run — the stricter
//! peer of the canonicalize path ([`crate::canonical`]). Where that
//! path drops unknown members and collects every issue (ADR-0667's
//! Drop policy), this one adds the structural gate — the raw document
//! checked against the published JSON Schema the library embeds —
//! before the shared decode-and-validate step, and fails on the first
//! issue found.

use ontology_graph_spec::model::GraphModel;

use crate::canonical::decode_validated;
use crate::error::{first_issue, first_violation, OntologyError};
use crate::parse::parse_document_value;
use crate::serialize::to_json_value;
use crate::spec::schema_uri_mismatch;

/// Parse and validate an ontology document from JSON or YAML bytes.
///
/// The syntax layer is Relate's: the syntax is detected by a strict
/// JSON parse (ADR-0227 §3), the document is parsed into the ordered
/// value model, and the construct policy and depth screen run before
/// anything else (ADR-0227 §4). The root `schema` field is gated on the
/// canonical URI of a released spec version (ADR-0487 §1, widened to
/// the released set: an accepted older version is decoded through the
/// library's no-op migration, which re-stamps the model to the latest —
/// one model, one latest dialect). The raw document is then checked
/// against the published JSON Schema the library embeds — closed
/// shapes, required members, enums, unknown members rejected — decoded
/// into the typed model, and core-validated. The first issue found is
/// the failure — the full list and the dropped-unknown-members rule
/// belong to the canonicalize path (ADR-0667).
///
/// # Errors
///
/// - [`OntologyError::InvalidUtf8`] — the bytes are not UTF-8.
/// - [`OntologyError::Syntax`] — the document is not well-formed in its
///   detected syntax.
/// - [`OntologyError::UnsupportedConstruct`] — the document uses a
///   construct outside the JSON-equivalent value model (non-string mapping
///   keys, custom tags, non-finite floats, multiple YAML documents).
/// - [`OntologyError::UnsupportedSpecVersion`] — the `schema` URI is not
///   the canonical URI of a released spec version; the message names
///   1.1.0 as the highest supported version and its exact URI.
/// - [`OntologyError::Validation`] — the document violates the published
///   schema, fails the library's decode, or the library's core
///   validation; the error names the violated field/path and carries the
///   library's own message.
pub fn parse_ontology_document(bytes: &[u8]) -> Result<GraphModel, OntologyError> {
    let source = parse_document_value(bytes)?;
    schema_uri_mismatch(&source.root)
        .map_err(|uri| OntologyError::UnsupportedSpecVersion { uri })?;
    // The structural gate: the published schema the library embeds —
    // closed shapes, required members, enums — checked over the raw
    // document, so the facade and the markdown vault keep rejecting
    // unknown members. The first violation is the failure.
    let json = to_json_value(&source.root)?;
    if let Err(violations) = ontology_graph_spec::validate_document_schema(&json) {
        return Err(first_violation(&violations));
    }
    // The typed path's decode and validation, through the one
    // decode-and-validate step the envelope readers share
    // (`decode_validated`): the first issue found is the failure —
    // the full list belongs to the canonicalize path (ADR-0667).
    decode_validated(&source).map_err(|issues| first_issue(&issues))
}
