//! Typed errors for ontology document parsing and validation (ADR-0227,
//! ADR-0364, ADR-0487), plus the canonicalize path's user-facing
//! envelopes (ADR-0667). The spec-version vocabulary — the pin, the
//! released list, the support sentence — lives in [`crate::spec`], the
//! one home; this module keeps only the typed variants that render it.
//!
//! The validation rows are the published spec library's texts: a
//! core-validation issue, a schema violation or a decode failure is
//! rendered through the row helpers below, each carrying the library's
//! own code and message. The envelope HEADS stay ours verbatim.

use ontology_graph_spec::validate::Issue;

use ontology_graph_spec::codec::SchemaViolations as Violations;

use crate::format::DocumentFormat;
use crate::spec::{spec_version_support, MAX_SUPPORTED_SPEC_VERSION};

/// A construct outside the JSON-equivalent value model of ADR-0227 §4,
/// the typed handle behind [`OntologyError::UnsupportedConstruct`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Construct {
    /// A YAML anchor or alias; the value model has no alias concept.
    #[error("anchors and aliases are not supported")]
    AnchorsAndAliases,
    /// A non-finite float (`.inf` / `.nan`): rejected by the parse path and,
    /// for a hand-built value the parser never saw, by the serializers.
    #[error("non-finite floats (.inf/.nan) are not supported")]
    NonFiniteFloat,
    /// A mapping key that is not a string.
    #[error("non-string mapping keys are not supported")]
    NonStringKey,
    /// A custom YAML tag; carries the tag as written.
    #[error("custom tags are not supported (found tag '{0}')")]
    CustomTag(String),
    /// More than one YAML document in the input; carries the count.
    #[error("expected a single YAML document, found {0} (multi-document input is not supported)")]
    MultipleDocuments(usize),
}

/// Errors produced while parsing, validating or serializing an ontology
/// document.
///
/// Every variant names the violated construct: syntax errors name the
/// detected syntax and carry the parser's message, the spec-version gate
/// names the offending URI and the highest supported version, and
/// validation errors carry a `/`-separated path to the violated field plus
/// a message naming it.
#[derive(Debug, thiserror::Error)]
pub enum OntologyError {
    /// The submitted bytes are not valid UTF-8.
    #[error("ontology document is not valid UTF-8: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),

    /// The document is not syntactically valid in its detected syntax
    /// (rendered as `JSON` or `YAML`).
    #[error("invalid ontology document syntax ({syntax}): {message}")]
    Syntax {
        /// The syntax the input was parsed as.
        syntax: DocumentFormat,
        /// The parser's message.
        message: String,
    },

    /// The document parses but uses a construct outside the JSON-equivalent
    /// value model of ADR-0227 §4 (non-string mapping keys, custom tags,
    /// anchors and aliases, non-finite floats, multiple documents, …).
    #[error("unsupported construct in ontology document: {0}")]
    UnsupportedConstruct(Construct),

    /// The document's `schema` URI is not the canonical URI of a
    /// released Ontology Graph Spec version (ADR-0487 §1's exact-URI
    /// rule widened to the released set; the base and the version
    /// segment are both checked, so a draft line, an unreleased
    /// version, a prerelease suffix or another host is refused). The
    /// message names the highest supported version through
    /// [`spec_version_support`], the one sentence both spec-version
    /// refusals share.
    #[error(
        "Unsupported ontology spec version: '{uri}'. {}",
        spec_version_support()
    )]
    UnsupportedSpecVersion {
        /// The URI found in the document's `schema` field.
        uri: String,
    },

    /// The document violates the published Ontology Graph Spec schema
    /// (a schema violation, a core-validation issue, or a decode
    /// failure of the spec library). `path` is a `/`-separated path to
    /// the violated field (e.g. `/nodes/Actor/properties/id/type`, or
    /// `/` when the failure names the document as a whole); the message
    /// is the library's own text. The spec version is interpolated from
    /// [`MAX_SUPPORTED_SPEC_VERSION`] so it cannot drift from the gate.
    #[error(
        "ontology document violates the Ontology Graph Spec {MAX_SUPPORTED_SPEC_VERSION} schema \
         at {path}: {message}"
    )]
    Validation {
        /// Path to the violated field (`/` is the document root).
        path: String,
        /// What rule was violated.
        message: String,
    },

    /// The document is valid, but a cross-reference the ADR-0226 mappings
    /// rely on cannot be resolved: a relationship target with no `node`, a
    /// node with no identifying label, an empty constraint property list,
    /// a `PROPERTY_TYPE` constraint, and the other loud failures ADR-0364
    /// §5.4 enumerates. The published schema cannot express these
    /// cross-references and spec-valid constructs stay valid, so the
    /// mappings that consume them report the failure at `apply`.
    #[error("ontology mapping failed: {0}")]
    Mapping(String),

    /// The document's structural nesting exceeds the depth limit (128
    /// levels, matching serde_json's recursion cap). An iterative
    /// pre-screen rejects such documents before the recursive parsers
    /// run: saphyr recurses per nesting level with no cap of its own, so
    /// an unbounded document (e.g. a one-line `- ` run) would overflow
    /// the stack and abort the process instead of failing with a typed
    /// error.
    #[error("ontology document nesting exceeds the {limit}-level depth limit")]
    NestingTooDeep {
        /// The enforced nesting limit.
        limit: usize,
    },

    /// The canonicalize path's parse envelope (ADR-0667): the document
    /// failed to parse both as JSON and as YAML, and each attempt's own
    /// message rides along under its syntax's label.
    #[error(
        "The ontology document could not be parsed as a graph-spec JSON or YAML document.\n\
         JSON: {json}\n\
         YAML: {yaml}"
    )]
    UnparsableDocument {
        /// The JSON attempt's message.
        json: String,
        /// The YAML attempt's message.
        yaml: String,
    },

    /// The canonicalize path's version envelope (ADR-0667): the
    /// document's `schema` field names a version the gate does not
    /// support. Like its sibling [`OntologyError::UnsupportedSpecVersion`]
    /// the variant carries the URI — the support sentence is composed
    /// once, in [`spec_version_support`], which both `Display`s call.
    #[error(
        "The ontology document uses an unsupported graph-spec version. The document names \
         '{uri}'; {}",
        spec_version_support()
    )]
    UnsupportedGraphSpecVersion {
        /// The URI found in the document's `schema` field.
        uri: String,
    },

    /// The canonicalize path's validation envelope (ADR-0667): every
    /// issue the core validation found, pre-joined — `[<code>] <message>
    /// (<path>)` rows, semicolon-separated, capped at
    /// [`MAX_ISSUES_IN_ERROR`] with an ellipsis-and-count suffix — so the
    /// variant's `Display` is the user-facing text verbatim. The codes
    /// and messages are the spec library's.
    #[error("The ontology document failed validation. {rendered}")]
    ValidationFailed {
        /// The capped, joined issue rendering.
        rendered: String,
    },

    /// The stored-document parse path's validation envelope (ADR-0667):
    /// every issue the validation of already-stored bytes found, pre-joined
    /// — `<code>: <message> (<path>)` rows, newline-separated, uncapped —
    /// so the variant's `Display` is the user-facing text verbatim. The
    /// rows are not the canonicalize envelope's: a stored document is
    /// reported whole, never elided.
    #[error("The stored ontology is invalid:\n{rendered}")]
    StoredInvalid {
        /// The joined, uncapped issue rendering.
        rendered: String,
    },

    /// The canonicalize path's encode failure (ADR-0667): the model
    /// stands — it decoded and validated — but the library's compact
    /// encode of it failed, so the canonical bytes could not be
    /// written. Unreachable for a model this crate decoded (its
    /// schema url is the released latest and its floats are finite);
    /// a hand-built model outside those invariants carries the
    /// library's own error text. Its sibling
    /// [`OntologyError::Mapping`] keeps the ADR-0364 §5.4
    /// cross-reference refusals alone.
    #[error("the canonical form could not be encoded: {message}")]
    CanonicalEncode {
        /// The library's own encode error text.
        message: String,
    },
}

impl OntologyError {
    /// Whether this failure is document-shaped — the stored bytes did
    /// not decode as a document at all (neither parse, or the
    /// spec-version gate) — the one classification the procedure
    /// family's stored-document error path branches on: those failures
    /// render as an undecodable stored document, every other failure as
    /// its own `Display`. Exhaustive over the variants, so a variant
    /// added later joins a side by decision, not by falling through a
    /// wildcard.
    pub fn is_document_shaped(&self) -> bool {
        match self {
            Self::UnparsableDocument { .. } | Self::UnsupportedGraphSpecVersion { .. } => true,
            Self::InvalidUtf8(_)
            | Self::Syntax { .. }
            | Self::UnsupportedConstruct(_)
            | Self::UnsupportedSpecVersion { .. }
            | Self::Validation { .. }
            | Self::Mapping(_)
            | Self::NestingTooDeep { .. }
            | Self::ValidationFailed { .. }
            | Self::StoredInvalid { .. }
            | Self::CanonicalEncode { .. } => false,
        }
    }

    /// Canonical message for a failure while decoding or validating a stored
    /// ontology document (ADR-0667): document-shaped failures carry the
    /// stored-document prefix; validation envelopes render verbatim.
    pub fn stored_document_message(&self) -> String {
        if self.is_document_shaped() {
            format!("The stored ontology is not a valid ontology document: {self}")
        } else {
            self.to_string()
        }
    }
}

/// How many validation issues the
/// [`OntologyError::ValidationFailed`] envelope carries before the
/// ellipsis-and-count suffix takes over.
pub(crate) const MAX_ISSUES_IN_ERROR: usize = 5;

/// The one absent-path policy, stated once (the library's `Issue::path`
/// is `Option<String>`): an issue without a path names the document as
/// a whole. The row shapes below render no parenthesized tail for it;
/// the typed shape carries the root `/` — the one path its `Display`
/// always names. No issue the library's decode or core validation
/// emits today is pathless, so the policy is the boundary both
/// renderers share rather than a state either reaches.
fn issue_path(issue: &Issue) -> Option<&str> {
    issue.path.as_deref()
}

/// One issue row with the given code decoration — the row shape the
/// two envelopes share, `"<decoration> <message> (<path>)"`, differing
/// only in how the code is written. A row without a path renders no
/// parenthesized tail — the absent-path rendering of [`issue_path`]'s
/// one policy.
fn issue_row(issue: &Issue, code: impl std::fmt::Display) -> String {
    match issue_path(issue) {
        Some(path) => format!("{code} {} ({path})", issue.message),
        None => format!("{code} {}", issue.message),
    }
}

/// Render the validation envelope's issue list: up to
/// [`MAX_ISSUES_IN_ERROR`] rows joined by `"; "`, then — when more were
/// found — an ellipsis and the count of the unshown remainder.
pub(crate) fn render_issues(issues: &[Issue]) -> String {
    let mut rendered = issues
        .iter()
        .take(MAX_ISSUES_IN_ERROR)
        .map(|issue| issue_row(issue, format_args!("[{}]", issue.code)))
        .collect::<Vec<_>>()
        .join("; ");
    if issues.len() > MAX_ISSUES_IN_ERROR {
        let more = issues.len() - MAX_ISSUES_IN_ERROR;
        rendered.push_str(&format!(" … and {more} more"));
    }
    rendered
}

/// Render the stored-document validation envelope's issue list (ADR-0667):
/// every row — `<code>: <message> (<path>)`, colon-joined — newline-
/// separated, uncapped. A stored document is reported whole.
pub(crate) fn render_stored_issues(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(|issue| issue_row(issue, format_args!("{}:", issue.code)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The one issue shape a spec-library decode failure becomes: the
/// library's message under the `decode` code, at the document root —
/// the row the canonicalize and stored envelopes render and the typed
/// path reports like any other issue, so a decode failure and a
/// validation failure read alike.
pub(crate) fn decode_issue(error: &ontology_graph_spec::codec::Error) -> Issue {
    Issue::new("decode", error.to_string(), "/")
}

/// The typed-parse path's view of one issue — the shape
/// [`OntologyError::Validation`] carries, so the fail-fast parse path
/// reports the same sentence the envelope renders. The absent-path
/// rendering of [`issue_path`]'s policy: the root `/` stands in, the
/// one path the typed `Display` always names.
fn issue_error(issue: &Issue) -> OntologyError {
    OntologyError::Validation {
        path: issue_path(issue).unwrap_or("/").to_owned(),
        message: issue.message.clone(),
    }
}

/// The typed path's first-failure policy for schema violations — the
/// sibling of [`first_issue`] for the published schema's `Violations`
/// payload. The first violation is the failure (the same
/// first-of-a-list policy `first_issue` states for decode/validation
/// issues); the invariant that an `Err` carries at least one violation
/// is the library's, not ours, so an empty list degrades to the
/// envelope's own refusal naming the path — never a panic on a
/// third-party payload this crate did not build.
pub(crate) fn first_violation(violations: &Violations) -> OntologyError {
    match violations.violations().first() {
        Some(line) => {
            let (message, path) = violation_parts(line);
            OntologyError::Validation { path, message }
        }
        // The library returned Err with no violations — report the
        // fact, not a panic on a third-party payload.
        None => OntologyError::Validation {
            path: "/".to_owned(),
            message: "the document violates the published schema".to_owned(),
        },
    }
}

/// The typed-parse path's view of the first issue of a list — the
/// fail-fast step over every issue the decode-and-validate step
/// collected. An issue list reaching this helper carries at least one
/// issue by construction.
pub(crate) fn first_issue(issues: &[Issue]) -> OntologyError {
    issues
        .first()
        .map(issue_error)
        .expect("a failed validation carries at least one issue")
}

/// One schema-violation line — the spec library composes each as
/// `"<message> at <pointer>"` (its codec's own shape, `error at
/// instance_path`, the pointer an RFC 6901 instance path, empty for a
/// root violation) — split back into the typed path and message
/// [`OntologyError::Validation`] carries. The library exposes no
/// structured violation accessor (the line is the whole payload), so
/// the composed shape is its contract as this crate can read it. A
/// line whose split yields no valid pointer — reachable today through
/// a user-controlled document key that itself contains `" at "` (the
/// split then lands inside the pointer, `/nodes/x at y/label` leaving
/// `y/label` as the tail) — degrades to the whole line as the message
/// at the document root: the violation is still reported honestly,
/// and untrusted input can never panic the parse.
pub(crate) fn violation_parts(line: &str) -> (String, String) {
    match line.rsplit_once(" at ") {
        // A line whose pointer is empty: the whole message at the
        // document root.
        Some((message, "")) => (message.to_owned(), "/".to_owned()),
        Some((message, path)) if path.starts_with('/') => (message.to_owned(), path.to_owned()),
        // No valid pointer in the split — the whole line as the
        // message at the document root, never a panic.
        _ => (line.to_owned(), "/".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A violation line splits at its trailing pointer; an empty
    /// pointer is the root, and a line with no pointer suffix is the
    /// whole message at the root.
    #[test]
    fn violation_lines_split_into_path_and_message() {
        assert_eq!(
            violation_parts("not allowed ('bogus' was unexpected) at /nodes/N"),
            (
                "not allowed ('bogus' was unexpected)".to_owned(),
                "/nodes/N".to_owned()
            )
        );
        assert_eq!(
            violation_parts("root violation at "),
            ("root violation".to_owned(), "/".to_owned())
        );
        assert_eq!(
            violation_parts("a message at b at /deep/path"),
            ("a message at b".to_owned(), "/deep/path".to_owned())
        );
    }

    /// A line whose split yields no valid pointer degrades to the whole
    /// line as the message at the document root — the violation is
    /// still reported honestly, and untrusted input can never panic
    /// the parse. The trailing-tail shape is today reachable through a
    /// user-controlled document key containing `" at "`: the library
    /// composes `<message> at /nodes/x at y/label`, and the split at
    /// the last separator leaves `y/label` — not a pointer.
    #[test]
    fn an_unshaped_violation_line_degrades_to_the_whole_message_at_the_root() {
        for line in [
            "no pointer here",
            "a message at noon",
            "5 is not of type \"string\" at /nodes/x at y/label",
        ] {
            assert_eq!(
                violation_parts(line),
                (line.to_owned(), "/".to_owned()),
                "{line}"
            );
        }
    }

    /// The crafted-key shape end to end: a document key containing the
    /// library's `" at "` separator makes the violation line split
    /// inside the pointer, and the typed parse answers the whole line
    /// as the message at the document root — reported honestly, never
    /// a panic on untrusted input.
    #[test]
    fn a_document_key_containing_the_separator_degrades_to_the_whole_line() {
        let document =
            crate::tests::document("t", r#","nodes":{"x at y":{"label":"N","bogus":1}}"#);
        let err = crate::parse_ontology_document(document.as_bytes()).unwrap_err();
        let OntologyError::Validation { path, message } = err else {
            panic!("the schema violation is a Validation error: {err}")
        };
        assert_eq!(path, "/", "{message}");
        assert!(
            message.ends_with("at /nodes/x at y"),
            "the whole line rides the message: {message}"
        );
    }
}
