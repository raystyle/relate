//! Acceptance tests for the ontology document crate on the published
//! Ontology Graph Spec shape (ADR-0364, raised to 1.1.0 by ADR-0487,
//! to 1.2.0 by ADR-0810, to 2.0.0 by ADR-0874).
//!
//! The coverage follows the vendored schema clause by clause: the
//! exact-URI gate, the closed root, node/labels/property/relationship
//! entries, `RelationshipTarget`, the id-keyed constraint maps with the
//! uppercase `type` enum, the closed 39-token `Neo4jType` vocabulary, the
//! typed extension envelopes, the JSON/YAML round trips with key order
//! preserved, the rejection of every pre-bump shape, and the ADR-0226
//! graph-type derivation on spec-shape documents.

#![forbid(unsafe_code)]

#[path = "acceptance/clauses.rs"]
mod clauses;
#[path = "acceptance/conversions.rs"]
mod conversions;
#[path = "acceptance/extensions.rs"]
mod extensions;
#[path = "acceptance/fixtures.rs"]
mod fixtures;
#[path = "acceptance/gate.rs"]
mod gate;
#[path = "acceptance/graph_type.rs"]
mod graph_type;
#[path = "acceptance/support.rs"]
mod support;
