//! The canonicalize path (ADR-0667, the engine swap of ADR-0744 §4):
//! the storage codec behind `db.ontology.set`'s document handling,
//! with the published spec library as the document engine.
//!
//! [`canonicalize_ontology_document`] parses the submitted bytes as JSON
//! first and as YAML when the JSON parse fails (Relate's own syntax
//! layer — the construct policy and the depth screen of ADR-0227
//! §3/§4), gates the parsed root on a released spec version (every
//! canonical URI the gate accepts, the tolerant spellings normalized),
//! then hands the **original text** to the library's pinned decode —
//! unknown members dropped (ADR-0667's Drop policy), the `label`
//! shorthand and the property flags expanded into their longhand
//! constraints, an older released version's URI re-stamped to the
//! latest — runs the library's core validation, and answers the
//! canonical JSON as the library's own compact encode: the model as it
//! stands, keys in the schema's member order, defaults and empties
//! omitted. The fixed-point and JSON/YAML-equivalence properties are
//! the library's own (asserted by its spec-tests); this codec's tests
//! pin the bytes.
//!
//! Every failure renders one of three user-facing envelopes, verbatim —
//! the envelope heads stay ours, the issue rows are the library's
//! texts:
//!
//! - both parses failed —
//!   `The ontology document could not be parsed as a graph-spec JSON or
//!   YAML document.` with each attempt's message under its syntax label;
//! - the `schema` field names an unsupported version —
//!   `The ontology document uses an unsupported graph-spec version.` with
//!   the reason;
//! - the decode or the validation found issues —
//!   `The ontology document failed validation.` with every issue as
//!   `[<code>] <message> (<path>)`, semicolon-joined, capped at
//!   [`MAX_ISSUES_IN_ERROR`](crate::error::MAX_ISSUES_IN_ERROR) issues
//!   plus an ellipsis-and-count suffix.
//!
//! Two stored-document readers share the codec's parse and version gate
//! (ADR-0667): [`parse_stored_ontology_document`] decodes and validates
//! the stored bytes with every issue collected (rendered whole in the
//! stored-document envelope), and [`render_ontology_document`]
//! re-serializes the parsed value tree in the requested format with no
//! structural validation — the stored bytes as they were committed,
//! key order included.

use ontology_graph_spec::codec::{decode_json, decode_yaml, encode_json_compact};
use ontology_graph_spec::model::GraphModel;
use ontology_graph_spec::validate::{Issue, ValidationSet};

use crate::error::{decode_issue, render_issues, render_stored_issues, OntologyError};
use crate::format::DocumentFormat;
use crate::parse::{parse_attempts, ParsedDocument, ParsedSource};
use crate::spec::schema_uri_mismatch;
use crate::value::Value;

/// Parse and canonicalize an ontology document from JSON or YAML bytes:
/// the canonical JSON text the storage layer keeps.
///
/// # Errors
///
/// - [`OntologyError::UnparsableDocument`] — the bytes parse neither as
///   JSON nor as YAML.
/// - [`OntologyError::UnsupportedGraphSpecVersion`] — the root `schema`
///   member names a version the gate does not support.
/// - [`OntologyError::ValidationFailed`] — the library's decode or core
///   validation found issues; the envelope carries every issue found,
///   capped at [`MAX_ISSUES_IN_ERROR`](crate::error::MAX_ISSUES_IN_ERROR)
///   with an ellipsis-and-count suffix.
///
/// The invalid-UTF-8, construct and nesting failures of the two parse
/// attempts ride the unparsable envelope: neither attempt can read such
/// bytes, so each attempt's line carries the same message.
pub fn canonicalize_ontology_document(bytes: &[u8]) -> Result<String, OntologyError> {
    canonicalize_ontology_document_with_model(bytes).map(|(canonical, _)| canonical)
}

/// Parse, validate, and canonicalize an ontology document, returning both its
/// canonical JSON bytes and decoded [`GraphModel`] from a single decode pass.
pub fn canonicalize_ontology_document_with_model(
    bytes: &[u8],
) -> Result<(String, GraphModel), OntologyError> {
    let source = codec_root(bytes)?;
    let model = decode_validated(&source).map_err(|issues| OntologyError::ValidationFailed {
        rendered: render_issues(&issues),
    })?;
    let canonical = canonical_json(&model)?;
    Ok((canonical, model))
}

/// Parse and validate an already-stored document (ADR-0667): the codec's
/// parse and version gate, then the library's decode and core
/// validation with every issue collected — the reader `apply`
/// interprets the stored bytes with. Unlike [`canonicalize_ontology_document`]
/// the decoded model is the answer, and a validation failure renders the
/// stored-document envelope: every row, newline-joined, never elided.
///
/// # Errors
///
/// - [`OntologyError::UnparsableDocument`] / [`OntologyError::UnsupportedGraphSpecVersion`]
///   — the stored bytes failed the parse or the version gate; the caller
///   that names the document as stored wraps these.
/// - [`OntologyError::StoredInvalid`] — the stored document failed the
///   library's decode or core validation.
pub fn parse_stored_ontology_document(bytes: &[u8]) -> Result<GraphModel, OntologyError> {
    let source = codec_root(bytes)?;
    decode_validated(&source).map_err(|issues| OntologyError::StoredInvalid {
        rendered: render_stored_issues(&issues),
    })
}

/// Re-render an already-stored document in the requested format
/// (ADR-0667): the codec's parse and version gate, then the canonical
/// serialization of the parsed value tree — no structural validation, so
/// a document whose members the current schema does not know still
/// renders, in the key order it was committed with. A parse or
/// version-gate failure is the envelope verbatim: the stored bytes no
/// longer decode, and the reader that serves them fails.
pub fn render_ontology_document(
    bytes: &[u8],
    format: DocumentFormat,
) -> Result<String, OntologyError> {
    let source = codec_root(bytes)?;
    match format {
        DocumentFormat::Json => crate::serialize::to_json_string(&source.root),
        DocumentFormat::Yaml => crate::serialize::to_yaml_string(&source.root),
    }
}

/// The canonical JSON of a decoded model — the library's compact encode,
/// the same form [`canonicalize_ontology_document`] stores. The
/// markdown vault's committed-file gate re-serializes the document it
/// parsed through this one path, so the committed schema's document is
/// the canonical form, never a second spelling.
///
/// # Errors
///
/// Never for a model this crate decoded (its schema url is the released
/// latest and its floats are finite); a hand-built model outside those
/// invariants fails with [`OntologyError::CanonicalEncode`], carrying
/// the library's own error text.
pub fn canonical_json(model: &GraphModel) -> Result<String, OntologyError> {
    encode_json_compact(model).map_err(|error| OntologyError::CanonicalEncode {
        message: error.to_string(),
    })
}

/// The codec's parse steps every stored-document reader shares (ADR-0667):
/// the UTF-8 decode, the one syntax decision ([`parse_attempts`], the
/// shared primitive — this codec owns only the envelope mapping, not
/// the JSON-then-YAML ordering), and the spec-version gate — each
/// failure rendered as its user-facing envelope, so `set`, `get` and
/// `apply` report one wording per failure. The answer is the parsed
/// document's three facts, named ([`ParsedSource`]) — the original
/// text and the syntax it was read as included, so the library's
/// decode below is pinned to the syntax the screen already validated.
fn codec_root(bytes: &[u8]) -> Result<ParsedSource<'_>, OntologyError> {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => {
            let message = err.to_string();
            return Err(OntologyError::UnparsableDocument {
                json: message.clone(),
                yaml: message,
            });
        }
    };
    // JSON first (ADR-0227 §3, stated once in the shared primitive):
    // only a document that parses as neither syntax is refused here,
    // each attempt's message riding the envelope.
    let parsed = match parse_attempts(text) {
        ParsedDocument::Json(root) => ParsedSource {
            root,
            text,
            format: DocumentFormat::Json,
        },
        ParsedDocument::Yaml(root, _) => ParsedSource {
            root,
            text,
            format: DocumentFormat::Yaml,
        },
        ParsedDocument::None { json, yaml } => {
            return Err(OntologyError::UnparsableDocument {
                json: json.to_string(),
                yaml: yaml.to_string(),
            })
        }
    };
    schema_uri_mismatch(&parsed.root)
        .map_err(|uri| OntologyError::UnsupportedGraphSpecVersion { uri })?;
    Ok(parsed)
}

/// The library's decode over the original text, pinned to the syntax the
/// screen read (the auto-detecting `GraphSpec::decode` would re-decide
/// what the screen already decided), behind one root-shape screen:
/// lenient — unknown members dropped (the Drop policy, ADR-0667) — and
/// expanding, the `label` shorthand and the `key`/`unique`/`must_exist`
/// flags becoming their longhand constraints and an older released
/// version's URI re-stamped to the latest. A codec failure is the one
/// `decode` issue ([`decode_issue`]), the library's message under the
/// `decode` code.
fn decode_document(source: &ParsedSource<'_>) -> Result<GraphModel, Issue> {
    // The root shape, matched once: an object root decodes; every
    // other variant is the one `invalid_type` issue the old structural
    // walk reported, each with its own kind word. The screen exists
    // because the library's serde decode accepts a JSON sequence as
    // the struct's positional form — an array root would mis-read as
    // a document whose `schema` member is its first element — while
    // Relate's value model gates the shape: a document's root is an
    // object.
    let not_an_object = |kind: &'static str| {
        Issue::new(
            "invalid_type",
            format!("the document root must be an object, found {kind}"),
            "/",
        )
    };
    match &source.root {
        Value::Object(_) => match source.format {
            DocumentFormat::Json => decode_json(source.text),
            DocumentFormat::Yaml => decode_yaml(source.text),
        }
        .map_err(|error| decode_issue(&error)),
        Value::Null => Err(not_an_object("null")),
        Value::Boolean(_) => Err(not_an_object("a boolean")),
        Value::Integer(_) => Err(not_an_object("an integer")),
        Value::Float(_) => Err(not_an_object("a float")),
        Value::String(_) => Err(not_an_object("a string")),
        Value::Array(_) => Err(not_an_object("an array")),
    }
}

/// The codec's decode-and-validate step, shared by the two envelope
/// readers and the typed path
/// ([`crate::parse_ontology_document`]): the library's lenient decode
/// — the Drop policy, a failure entering as the one-element issue
/// list — followed by its core validation, every issue collected. Each
/// path then renders the list through its own envelope policy: capped
/// here, whole in the stored reader, first-issue in the typed path.
pub(crate) fn decode_validated(source: &ParsedSource<'_>) -> Result<GraphModel, Vec<Issue>> {
    let model = decode_document(source).map_err(|issue| vec![issue])?;
    let issues = model.validate(&ValidationSet::core());
    if issues.is_empty() {
        Ok(model)
    } else {
        Err(issues)
    }
}

#[cfg(test)]
mod tests;
