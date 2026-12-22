//! The spec-version policy's one home (ADR-0744 §4): the version
//! vocabulary, the gate constants, the support sentence both
//! spec-version refusals share, and the spec-version gate itself.
//! Nothing outside this module carries a version spelling — the typed
//! variants ([`crate::error`]) render the facts, the document paths
//! ([`crate::canonical`], [`crate::parse_ontology_document`]) consult
//! the gate. The facts themselves are the published spec crate's
//! (`ontology_graph_spec::model::version`): the ceiling, the released
//! list and the base are aliased from it, so ADR-0741's capability row
//! cannot drift from the library the engine runs — the one pin is
//! literal. [`PINNED_SCHEMA_URI`] is the exception: a `const` cannot
//! call the crate's `latest_schema_url()`, so it keeps the `concat!`
//! literal and the drift test below pins the two together.

use ontology_graph_spec::model::version;

use crate::value::Value;

/// The base of every canonical Ontology Graph Spec URI — the crate's
/// own constant, aliased so neither spelling can drift.
pub(crate) const SCHEMA_BASE: &str = version::SCHEMA_BASE;

/// Every released Ontology Graph Spec version the gate accepts, oldest
/// first, ending with the latest — the crate's released list, aliased
/// (never re-spelled): the ceiling [`MAX_SUPPORTED_SPEC_VERSION`] names
/// and the library's decode migrates from. The gate accepts the
/// canonical URI of each; an accepted older version is re-stamped to
/// the latest in the canonical form. A later released version joins the
/// list with the crate pin bump — its own ADR, per ADR-0487's closing
/// note.
pub(crate) const RELEASED_SPEC_VERSIONS: &[&str] = &version::GRAPH_SPEC_VERSIONS;

/// The canonical URI of the latest released Ontology Graph Spec: the
/// `$id` of the published `release-spec/v2.0.0` tag, the newest URI the
/// gate accepts, and the URI the canonical form re-stamps every
/// accepted document to. A `const` cannot call
/// [`version::latest_schema_url`], so the literal is pinned to it by
/// [`the_pin_matches_the_crate`].
pub const PINNED_SCHEMA_URI: &str = concat!(
    "https://neo4j.com/docs/ontology-graph-spec/",
    "2.0.0",
    "/schema.json"
);

/// The highest Ontology Graph Spec version this crate supports — the
/// crate's latest, aliased.
pub const MAX_SUPPORTED_SPEC_VERSION: &str = version::LATEST;

/// The support sentence both spec-version refusals end with — the one
/// composition of [`MAX_SUPPORTED_SPEC_VERSION`] and
/// [`PINNED_SCHEMA_URI`], so the two gates' messages cannot drift.
pub(crate) fn spec_version_support() -> String {
    format!(
        "This version of Relate supports up to Ontology Graph Spec \
         {MAX_SUPPORTED_SPEC_VERSION} ('{PINNED_SCHEMA_URI}')."
    )
}

/// The spec-version gate's one detection (ADR-0487 §1, widened to the
/// released set): the refusal of a root object's `schema` member that
/// is not the canonical URI of a released Ontology Graph Spec version —
/// `Err` carries the submitted URI for the caller's envelope. The URI
/// is read the way the published spec library reads it — surrounding
/// whitespace, trailing slashes and a missing `schema.json` normalized
/// away — and the version is then read by stripping the base once: what
/// remains must be a released version ([`RELEASED_SPEC_VERSIONS`]), so
/// the retired 1.0.0 main URI is accepted while its draft line, an
/// unreleased version, a prerelease suffix and another host are not.
/// `Ok` for every accepted spelling, and for every other shape (an
/// absent or non-string `schema` is the structural walk's to report).
/// Both document paths consult this before structure, each attaching
/// its own refusal envelope through one `map_err` expression: the typed
/// parse
/// ([`OntologyError::UnsupportedSpecVersion`](crate::OntologyError::UnsupportedSpecVersion)),
/// the canonicalize path
/// ([`OntologyError::UnsupportedGraphSpecVersion`](crate::OntologyError::UnsupportedGraphSpecVersion)).
///
/// The gate is stricter than the crate's decode layer (which accepts
/// any host and any patch or prerelease spelling of a released
/// version), so the crate's `Unsupported` path stays defense-in-depth
/// behind it.
pub(crate) fn schema_uri_mismatch(root: &Value) -> Result<(), String> {
    // An absent or non-string `schema` is not a URI at all — the
    // structural walk's to report — so the gate accepts the shape.
    let Some(uri) = root
        .as_object()
        .and_then(|object| object.get("schema"))
        .and_then(Value::as_str)
    else {
        return Ok(());
    };
    // The URI's base form — whitespace, trailing slashes and the schema
    // file name (with its separator, so a glued spelling such as
    // `1.1.0schema.json` is not a tolerant form) normalized away — then
    // the base stripped once, leaving the version segment the released
    // list holds. Both refusals share the one answer — the submitted
    // URI, for the caller's envelope — whether the base is not the
    // canonical one or the version segment is outside the released set.
    let base = uri.trim().trim_end_matches('/');
    let base = base.strip_suffix("/schema.json").unwrap_or(base);
    let accepted = base
        .trim_end_matches('/')
        .strip_prefix(SCHEMA_BASE)
        .is_some_and(|version| RELEASED_SPEC_VERSIONS.contains(&version));
    if accepted {
        Ok(())
    } else {
        Err(uri.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The released list ends at the ceiling the support sentence and
    /// the `ontology.supported_version` capability row name — an
    /// invariant the two error messages and the listing depend on, so
    /// it is asserted rather than assumed.
    #[test]
    fn the_released_list_ends_at_the_supported_ceiling() {
        assert_eq!(
            RELEASED_SPEC_VERSIONS.last().copied(),
            Some(MAX_SUPPORTED_SPEC_VERSION)
        );
    }

    /// The version pin and the crate cannot drift (ADR-0744 §4): the
    /// literal URI names exactly the crate's latest schema url, and the
    /// aliases the module derives from the crate agree with the
    /// composed url — so a crate bump that changes the latest version
    /// or its base flips the drift here instead of silently widening
    /// or narrowing the gate. (The ceiling and the released list are
    /// aliases of the crate's own constants, so asserting them against
    /// the constants they alias cannot fail; the two assertions below
    /// are the ones that can — the literal against the crate's
    /// function, and the literal against the composed form.)
    #[test]
    fn the_pin_matches_the_crate() {
        assert_eq!(PINNED_SCHEMA_URI, version::latest_schema_url());
        // And the aliases the module derives from the crate agree with
        // the composed url: the base plus the latest version.
        assert_eq!(
            PINNED_SCHEMA_URI,
            format!("{SCHEMA_BASE}{MAX_SUPPORTED_SPEC_VERSION}/schema.json")
        );
    }
}
