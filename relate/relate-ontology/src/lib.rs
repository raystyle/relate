//! The ontology document crate: the document engine of Neo4j's
//! published Ontology Graph Spec, with Relate's syntax layer,
//! envelopes and converter on top (ADR-0744 §4, which supersedes the
//! hand-rolled model, structural walk and codec of ADR-0227/ADR-0364/
//! ADR-0487 as revised by ADR-0667).
//!
//! `db.ontology.set` accepts a document in JSON or YAML 1.2. The syntax
//! layer is Relate's own: a strict-JSON sniff decides the syntax
//! (ADR-0227 §3), both syntaxes parse into one ordered, JSON-equivalent
//! value model ([`Value`]), and the construct policy — anchors and
//! aliases, non-string keys, custom tags, non-finite floats,
//! multi-document input, the 128-level depth cap — is enforced before
//! anything else reads the text (ADR-0227 §4). The root `schema` field
//! is then gated on the canonical URI of a released spec version —
//! today 1.0.0, 1.1.0, 1.2.0 and 2.0.0, read with the published library's tolerance,
//! the older ones accepted and re-stamped (ADR-0487 §1's exact-URI
//! rule, widened to the released set by ADR-0744 §1/§2). The version
//! facts are the crate's own (`ontology_graph_spec::model::version`),
//! aliased in [`spec`] so the capability row cannot drift.
//!
//! The document engine beyond the gate is the published library
//! (`ontology-graph-spec`, the semantics the database's own ontology
//! procedures run): its decode reads the original text leniently —
//! unknown members dropped — and expands the shorthands (a node's
//! `label` into `labels.identifier`, the `key`/`unique`/`must_exist`
//! property flags into named constraint entries, an explicit `false`
//! kept); its core validation checks the model; its compact encode is
//! the canonical form. The typed model ([`GraphModel`] and the
//! re-exported node/relationship/property/constraint types) is the
//! library's.
//!
//! Two document paths, two policies over the same engine:
//!
//! - [`parse_ontology_document`] — the fail-fast typed path the facade's
//!   `Database::commit_ontology_set` and the markdown vault's
//!   committed-file gate run — adds the structural gate on top: the raw
//!   document checked against the published JSON Schema the library
//!   embeds (closed shapes, required members, enums), so unknown
//!   members are rejected there. The first issue found is the failure.
//! - [`canonicalize_ontology_document`] — the storage codec behind
//!   `db.ontology.set` — drops unknown members instead (ADR-0667's Drop
//!   policy), collects every issue, and stores the library's canonical
//!   JSON. Its failures render the three user-facing envelopes.
//!
//! Two stored-document readers share the codec's parse and version gate
//! (ADR-0667): [`parse_stored_ontology_document`] decodes and validates
//! the stored bytes with every issue collected, and
//! [`render_ontology_document`] re-serializes the parsed value tree in
//! the requested format with no structural validation.
//!
//! Of ADR-0226's mappings, only the ontology → graph-type converter
//! ships (ADR-0229 §4): [`to_graph_type_body`] compiles a document into
//! the CIP-176 graph-type body `db.ontology.apply` sets together with
//! the conversion's skip reports (ADR-0667) — the
//! enforceable/descriptive split of ADR-0226 §2, re-based on main's
//! shapes by ADR-0364 §5, on the published 1.1.0 shapes by ADR-0487
//! §3, and on the library's model by ADR-0744 §4. The document →
//! `system_ontologies` graph mapping (ADR-0226 §1) is deleted (ADR-0229;
//! the namespace is hidden, ADR-0830), so no graph is derived from a
//! stored document.
//!
//! ```
//! let doc = relate_ontology::parse_ontology_document(
//!     br#"{"schema": "https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json",
//!         "id": "example", "version": "1",
//!         "nodes": {"person": {"label": "Person",
//!                              "properties": {"id": {"type": "STRING", "key": true}}}},
//!         "relationships": {"knows": {"type": "KNOWS",
//!                                     "from": {"node": "person"},
//!                                     "to": {"node": "person"}}}}"#,
//! )
//! .unwrap();
//! assert_eq!(doc.id, "example");
//! assert_eq!(doc.version, "1");
//! assert_eq!(doc.nodes["person"].labels.identifier.as_deref(), Some("Person"));
//!
//! let mapping = relate_ontology::to_graph_type_body(&doc).unwrap();
//! assert_eq!(mapping.body.edge_types.len(), 1);
//! ```

#![forbid(unsafe_code)]

mod canonical;
mod document;
mod error;
#[cfg(test)]
mod fixtures;
mod format;
mod graph_type;
mod parse;
mod serialize;
mod spec;
#[cfg(test)]
mod tests;
mod tools;
mod value;

pub use canonical::{
    canonical_json, canonicalize_ontology_document, canonicalize_ontology_document_with_model,
    parse_stored_ontology_document, render_ontology_document,
};
pub use document::parse_ontology_document;
pub use error::{Construct, OntologyError};
pub use format::DocumentFormat;
pub use graph_type::{to_graph_type_body, GraphTypeMapping, SkipKind, SkipReport, SkippedProperty};
// The model types are the published spec library's (ADR-0744 §4),
// re-exported where the hand-rolled ones were: `GraphModel` for the
// document, `Node`/`Relationship` for the element entries.
pub use ontology_graph_spec::model::constraint::Constraint;
pub use ontology_graph_spec::model::custom::CustomValue;
pub use ontology_graph_spec::model::index_option::IndexOption;
pub use ontology_graph_spec::model::mapping::Mapping;
pub use ontology_graph_spec::model::node::{Labels, Node, NodeIndex};
pub use ontology_graph_spec::model::property::{Neo4jType, Property};
pub use ontology_graph_spec::model::relationship::{
    Relationship, RelationshipIndex, RelationshipTarget,
};
pub use ontology_graph_spec::model::tool::{Tool, ToolParameter};
pub use ontology_graph_spec::model::types::{
    ConstraintType, IndexType, ToolParameterType, ToolType,
};
pub use ontology_graph_spec::model::GraphModel;
pub use parse::{detect_format, parse_document_value, ParsedSource};
pub use serialize::{to_json_sorted_string, to_json_string, to_yaml_string};
pub use spec::{MAX_SUPPORTED_SPEC_VERSION, PINNED_SCHEMA_URI};
pub use tools::{
    is_valid_tool_name_char, parse_tool_type, validate_tool_names, CatalogWarning, NameAdjustment,
    OntologyToolCatalog, ParseToolScopeError, ParseToolTypeError, ReservedNameCollision,
    ReservedToolNameError, ResolvedTool, ToolArgError, ToolScope, ToolScopeKind, ToolSearchQuery,
    MAX_TOOL_NAME_LEN,
};
pub use value::Value;

// The map behind `Value::Object` — the enum already publishes the
// type; the re-export makes it nameable (relate-model's precedent).
pub use indexmap::IndexMap;
