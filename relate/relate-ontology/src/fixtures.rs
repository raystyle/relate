//! Fixtures shared by the crate's test modules: the Relate-authored
//! 1.1.0-shape example document and its parsed form (ADR-0364 §6,
//! ADR-0487 §4, on the published model since ADR-0744 §4).

use ontology_graph_spec::model::property::Neo4jType;
use ontology_graph_spec::model::types::ConstraintType;
use ontology_graph_spec::model::GraphModel;

/// The Relate-authored, 1.1.0-shape, validation-only example document.
///
/// The graph-spec repo ships no root-level `example.json` (the pinned
/// README's curl URLs are stale), and upstream's Go testdata example does
/// not validate against the graph-spec schema. This fixture covers every
/// `Neo4jType` token, all four constraint types, the nullable/empty forms
/// and every typed extension member; it deliberately contains spec-valid
/// constructs that `apply` rejects, so it pins the validator, not
/// convertibility (ADR-0364 §6, ADR-0487 §4).
pub(crate) const EXAMPLE_JSON: &str = include_str!("../schema/example.json");

/// The parsed and validated example document.
pub(crate) fn example_doc() -> GraphModel {
    crate::parse_ontology_document(EXAMPLE_JSON.as_bytes()).expect("example validates")
}

/// The vendored published schema itself — the fixture copy, kept as the
/// human-readable source and the schema-shape fixture; the runtime copy
/// the engine validates against is the one the published crate embeds.
const VENDORED_SCHEMA: &str = include_str!("../schema/ontology-graph-spec.schema.json");

/// The `$defs.<def>.enum` string vocabulary of the vendored schema —
/// the one walk the coverage tests consult, so neither re-hand-rolls
/// the schema read (and a second literal list cannot drift from it).
pub(crate) fn schema_enum(def: &str) -> Vec<String> {
    let schema: serde_json::Value =
        serde_json::from_str(VENDORED_SCHEMA).expect("vendored schema is valid JSON");
    schema["$defs"][def]["enum"]
        .as_array()
        .unwrap_or_else(|| panic!("vendored schema has a `$defs.{def}.enum` array"))
        .iter()
        .map(|token| {
            token
                .as_str()
                .unwrap_or_else(|| panic!("every `{def}` enum token is a string"))
                .to_owned()
        })
        .collect()
}

/// The `$defs.<def>.enum` vocabulary read into its typed enum — the one
/// typed read every token test shares (the fixtures' coverage tests and
/// the graph-type classification test alike), so the token is named in
/// the one failure message and no test re-spells the parse. The
/// conversion goes through the value model, never a hand-built wire
/// form, so a token that stops being a plain JSON string still
/// converts.
pub(crate) fn schema_tokens<T: serde::de::DeserializeOwned>(def: &str) -> Vec<T> {
    schema_enum(def)
        .iter()
        .map(|token| {
            serde_json::from_value(serde_json::Value::String(token.clone()))
                .unwrap_or_else(|e| panic!("`{def}` token '{token}' parses: {e}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_is_spec_shaped_and_validates() {
        let doc = example_doc();
        assert_eq!(doc.version, "1");
        assert_eq!(doc.id, "relate-ontology-example");
        assert!(!doc.nodes.is_empty());
        assert!(!doc.relationships.is_empty());
    }

    /// Every property type declared on the example's nodes and
    /// relationships.
    fn property_types(doc: &GraphModel) -> Vec<Neo4jType> {
        doc.nodes
            .values()
            .flat_map(|entry| entry.properties.values())
            .chain(
                doc.relationships
                    .values()
                    .flat_map(|entry| entry.properties.values()),
            )
            .map(|property| property.r#type)
            .collect()
    }

    fn constraint_types(doc: &GraphModel) -> Vec<ConstraintType> {
        doc.nodes
            .values()
            .flat_map(|entry| entry.constraints.values())
            .chain(
                doc.relationships
                    .values()
                    .flat_map(|entry| entry.constraints.values()),
            )
            .map(|constraint| constraint.r#type)
            .collect()
    }

    /// Every `Neo4jType` token of the published vocabulary parses and
    /// is covered by the example — walking the vendored schema's enum
    /// (the canonical spelling list this compilation unit can read) so
    /// a newly added token cannot be forgotten by the fixture.
    #[test]
    fn the_example_covers_every_neo4j_type_token() {
        let seen = property_types(&example_doc());
        let tokens = schema_tokens::<Neo4jType>("Neo4jType");
        assert_eq!(tokens.len(), 39, "the published vocabulary has 39 tokens");
        for token in &tokens {
            assert!(seen.contains(token), "example does not cover {token}");
        }
    }

    /// Same rule as the type-token test: every `ConstraintType` token
    /// of the published vocabulary parses and is covered by the
    /// example.
    #[test]
    fn the_example_covers_every_constraint_type() {
        let seen = constraint_types(&example_doc());
        for token in schema_tokens::<ConstraintType>("ConstraintType") {
            assert!(seen.contains(&token), "example does not cover {token}");
        }
    }
}
