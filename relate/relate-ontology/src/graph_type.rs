//! ADR-0226 §2: the ontology → graph-type mapping behind
//! `db.ontology.apply`, re-based on main's document shapes by ADR-0364
//! §5, on the published 1.1.0 shapes by ADR-0487 §3, revised by
//! ADR-0667, with the declaration rules of ADR-0668 and the model swap
//! of ADR-0744 §4 (the typed model is the published spec library's;
//! the decode has already expanded the shorthands, so a property's
//! `key`/`unique`/`must_exist` flags arrive here as named constraint
//! entries).
//!
//! [`to_graph_type_body`] compiles a decoded [`GraphModel`] into a
//! CIP-176 [`GraphTypeBody`] — in the canonical form the parser's own
//! rewriters produce: element types carry no aliases, edge endpoints are
//! label references, and constraints are top-level definitions
//! referencing the element by identifying label — together with the
//! conversion's skip reports ([`GraphTypeMapping::skipped`]): the
//! descriptive constructs with no graph-type equivalent, each as
//! `"<what> on <where>"`. The body feeds `db.ontology.apply`'s
//! `apply_verb` / `derive_constraints_typed` pipeline and persists with
//! `GraphTypeSpec::from_body` (both in `relate-executor`, the only layer
//! that can see the data; ADR-0226 §3).
//!
//! The split follows the spec's enforcement table. **Enforceable** —
//! compiled into the body:
//!
//! - Node entries: one node type spec per entry with the identifying
//!   label (`labels.identifier`, the one form — the decode expanded the
//!   `label` shorthand into it, keeping a `label` that names a
//!   *different* label beside it) and the implied labels; the local id
//!   never rides the body (label references resolve without aliases).
//!   One label, one node type (ADR-0668): a node type's identity is its
//!   identifying label, so a second entry declaring a declared label is
//!   a duplicate the mapping refuses by name.
//! - Property `type` tokens map through
//!   [`Neo4jType`](element::token_mapping), the one classification of
//!   the closed 39-token enum: the predefined scalars and temporal
//!   kinds map to the CIP-176 kind of the same name; `UUID` maps to
//!   CIP-246 `UUID`; the narrow numerics `FLOAT32` and
//!   `INTEGER8`/`INTEGER16`/`INTEGER32` widen to `FLOAT`/`INTEGER` for
//!   scalars and lists — the property type constraint still holds for
//!   narrower values — and keep their exact coordinate kinds inside
//!   `VECTOR<…>`; `LIST<X>` becomes `LIST<X NOT NULL>` (stored
//!   collections cannot hold nulls, so the inner type is a synonym, not
//!   a strengthening); the six `VECTOR<…>` tokens map to their
//!   coordinate kind with the property's `dimension`. The enum is
//!   `#[non_exhaustive]`: a token a later crate release adds is
//!   classified unrepresentable by name — reported as skipped, `ANY NOT
//!   NULL` when required — never silently dropped.
//! - A required property — the decode-expanded `must_exist` flag or an
//!   explicit `EXISTS` constraint, both arriving as `EXISTS` entries —
//!   declares its type `NOT NULL`; a required property whose type the
//!   body cannot express (`ANY`, `LIST<ANY>`, a `VECTOR<…>` without a
//!   dimension) still declares **`ANY NOT NULL`**, the graph-type
//!   existence alias. An optional property of such a type declares
//!   nothing, and either way the conversion reports it as skipped in
//!   the mapper's exact formats.
//! - The `KEY`/`UNIQUE` constraint entries — the decode-expanded
//!   `key`/`unique` flags beside the document's explicit objects, one
//!   uniform compilation — become constraint definitions over the
//!   listed properties' ids, composite and sorted by id
//!   when the list has more than one entry, keeping the entry's `name`
//!   (the library's generated name for a flag entry, the document's
//!   own for an explicit one). `PROPERTY_TYPE` entries fail loudly: the
//!   body cannot express a property-type assertion and dropping it
//!   would under-enforce.
//! - Relationship entries → the edge type specs of the types the
//!   document declares once, both endpoints as label references: a
//!   target naming a node resolves to that node's identifying label (a
//!   label the target also carries must spell it out exactly), a
//!   label-only target is a plain label reference, and a target with
//!   neither names no node at all. A type declared across several
//!   distinct resolved endpoint pairs defines no graph type at all
//!   (ADR-0668): no spec, no endpoint/property/constraint rows, its
//!   relationships writable under any labels — the vocabulary alone
//!   seeds the load, and the conversion reports the type as skipped.
//!   An entry restating an earlier entry's resolved pair identically
//!   compiles once; one restating it with a different payload is an
//!   [`OntologyError::Mapping`] failure (ADR-0668). A relationship
//!   entry's `type` is required by the published schema; the
//!   empty-string spelling still reaches this converter and fails here
//!   by name.
//! - A node entry whose content is all unrepresentable — no property
//!   declarations, not even `ANY NOT NULL` ones, and no implied labels —
//!   has no node type spec to build: the element type is dropped with a
//!   skip report, its constraints stay as definitions on the label, and
//!   relationship endpoints referencing it stay as plain label references
//!   without implying a declared node type.
//!
//! **Descriptive** fields are never compiled; each is reported as
//! skipped: element `aliases`, `description`, `reference`, a node's
//! optional labels, a relationship's endpoint cardinalities, and the
//! property-level `one_of`, `pattern`, `description`, `reference` and
//! `aliases`. The rest — the constraint and index `name`s,
//! every extension payload, the document metadata — is neither compiled
//! nor reported: the stored document is the sole source of truth, and
//! no graph is derived from it (ADR-0229 §3).
//!
//! Spec-valid constructs the graph-type body cannot express fail loudly
//! here rather than disappearing (ADR-0364 §5.4): a node with no
//! identifying label, two node entries sharing one identifying label
//! (one label, one node type, ADR-0668), a relationship entry with the
//! empty-string type, an endpoint naming no `nodes` entry or carrying a
//! label the referenced node does not have, a relationship entry
//! restating an earlier entry's resolved endpoint pair with a different
//! declaration (ADR-0668), an `EXISTS` constraint covering several
//! properties or naming an undeclared property, a `PROPERTY_TYPE`
//! constraint, an empty constraint property list, a constraint naming a
//! property its owner does not declare, an empty property name that
//! would be declared or asserted, and a non-positive vector dimension
//! are all [`OntologyError::Mapping`] errors naming the owner and
//! construct.

mod element;
mod relationships;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use ontology_graph_spec::model::GraphModel;
use relate_names::SmallName;
use relate_parser::{
    GraphTypeBody, GraphTypeConstraintSpec, GraphTypeElementRef, GraphTypeNodeTypeSpec,
};

use crate::OntologyError;
use element::{Element, ElementDecorations, ElementKind};
use relationships::compile_relationship_types;

/// One skipped property, as a property-level skip carries it: the
/// property's **id** — the wire `property` cell, what joins the report
/// back onto the document's ids, and since spec 2.0.0 removed the
/// property display `name` member also the message's spelling
/// (ADR-0826's report shape keeps its cells; the id/name split the
/// old resolution fed them died with the member, ADR-0874 §2).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SkippedProperty {
    /// The property's id in the element's map.
    pub id: String,
}

impl SkippedProperty {
    /// One skipped property from the document's entry: its id.
    pub fn of(id: &str) -> Self {
        Self { id: id.to_string() }
    }
}

/// One skip report: a construct the conversion left out, answered as
/// one entry of `db.ontology.apply`'s `skipped` column (ADR-0826). The
/// report carries its source as typed data — the facet, private, with
/// the property witness folded into the property-level variants so a
/// propertyless property report is unrepresentable — and the answer's
/// cells ([`Self::kind`], [`Self::message`], [`Self::property`])
/// render from it.
#[derive(Debug, Clone)]
pub struct SkipReport {
    /// The owning element's id — the document map key, or the
    /// relationship type for a multi-pair type report.
    pub element: String,
    /// The skip's source, as typed data.
    facet: SkipFacet,
}

/// The skip kind vocabulary (ADR-0826): the one closed classification,
/// spelled exactly as the reference contract's four tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SkipKind {
    /// A property type the graph-type body cannot express
    /// (`ANY`, `LIST<ANY>`, a dimensionless `VECTOR<…>`).
    NotRepresentableType,
    /// A descriptive member with no graph-type equivalent.
    NoEquivalent,
    /// An element whose content is all unrepresentable.
    EmptyElement,
    /// A relationship type declared across several distinct endpoint
    /// pairs (ADR-0668).
    AmbiguousRelationshipType,
}

impl SkipKind {
    /// The token the apply row's `kind` cell answers.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRepresentableType => "NOT_REPRESENTABLE_TYPE",
            Self::NoEquivalent => "NO_EQUIVALENT",
            Self::EmptyElement => "EMPTY_ELEMENT",
            Self::AmbiguousRelationshipType => "AMBIGUOUS_RELATIONSHIP_TYPE",
        }
    }
}

/// What was skipped, as typed data — the report's one source of truth;
/// [`SkipReport::kind`], [`SkipReport::message`] and
/// [`SkipReport::property`] render from it. Not part of the crate's
/// public contract: the apply row's four wire cells are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SkipFacet {
    /// A decoration on the element itself — `aliases`, `optional
    /// labels`, `description` or `reference`.
    Decoration { member: &'static str },
    /// A decoration on one property — `pattern`, `one_of`,
    /// `description`, `reference` or `alias` (singular, the
    /// property-level spelling).
    PropertyDecoration {
        property: SkippedProperty,
        member: &'static str,
    },
    /// A property type the body cannot express — `ANY`, `LIST<ANY>`,
    /// a dimensionless `VECTOR<…>`: the words name the form.
    Unrepresentable {
        property: SkippedProperty,
        what: Cow<'static, str>,
    },
    /// An element whose content is all unrepresentable.
    EmptyElement,
    /// A relationship type declared across several distinct endpoint
    /// pairs (ADR-0668).
    AmbiguousType,
    /// One endpoint's cardinality — `count`/`min_count`/`max_count`.
    Cardinality { end: &'static str },
}

impl SkipReport {
    /// An element-level decoration report (see [`SkipFacet::Decoration`]).
    pub fn decoration(element: &str, member: &'static str) -> Self {
        Self {
            element: element.to_string(),
            facet: SkipFacet::Decoration { member },
        }
    }

    /// A property-level decoration report (see
    /// [`SkipFacet::PropertyDecoration`]).
    pub fn property_decoration(element: &str, id: &str, member: &'static str) -> Self {
        Self {
            element: element.to_string(),
            facet: SkipFacet::PropertyDecoration {
                property: SkippedProperty::of(id),
                member,
            },
        }
    }

    /// An unrepresentable property type (see
    /// [`SkipFacet::Unrepresentable`]).
    pub fn unrepresentable(element: &str, id: &str, what: Cow<'static, str>) -> Self {
        Self {
            element: element.to_string(),
            facet: SkipFacet::Unrepresentable {
                property: SkippedProperty::of(id),
                what,
            },
        }
    }

    /// An element whose content is all unrepresentable (see
    /// [`SkipFacet::EmptyElement`]): the element type is dropped.
    pub fn empty_element(element: &str) -> Self {
        Self {
            element: element.to_string(),
            facet: SkipFacet::EmptyElement,
        }
    }

    /// A relationship type declared across several distinct endpoint
    /// pairs (see [`SkipFacet::AmbiguousType`], ADR-0668): it defines
    /// no graph type at all.
    pub fn ambiguous_type(rel_type: &str) -> Self {
        Self {
            element: rel_type.to_string(),
            facet: SkipFacet::AmbiguousType,
        }
    }

    /// One endpoint's cardinality report (see [`SkipFacet::Cardinality`]).
    pub fn cardinality(rel_id: &str, end: &'static str) -> Self {
        Self {
            element: rel_id.to_string(),
            facet: SkipFacet::Cardinality { end },
        }
    }

    /// The report's `property` cell — the skipped property's id, read
    /// from the facet; `None` for the element-level facets, which
    /// carry no witness by construction.
    #[must_use]
    pub fn property(&self) -> Option<&SkippedProperty> {
        match &self.facet {
            SkipFacet::PropertyDecoration { property, .. }
            | SkipFacet::Unrepresentable { property, .. } => Some(property),
            SkipFacet::Decoration { .. }
            | SkipFacet::EmptyElement
            | SkipFacet::AmbiguousType
            | SkipFacet::Cardinality { .. } => None,
        }
    }

    /// The report's `kind` cell — the closed vocabulary's token,
    /// rendered from the facet.
    #[must_use]
    pub fn kind(&self) -> SkipKind {
        match self.facet {
            SkipFacet::Decoration { .. }
            | SkipFacet::PropertyDecoration { .. }
            | SkipFacet::Cardinality { .. } => SkipKind::NoEquivalent,
            SkipFacet::Unrepresentable { .. } => SkipKind::NotRepresentableType,
            SkipFacet::EmptyElement => SkipKind::EmptyElement,
            SkipFacet::AmbiguousType => SkipKind::AmbiguousRelationshipType,
        }
    }

    /// The report's `message` cell — the human-readable report, in the
    /// reference contract's exact templates, rendered from the facet:
    /// `"<what> on <where>"`, a property named by its id.
    #[must_use]
    pub fn message(&self) -> String {
        match &self.facet {
            SkipFacet::Decoration { member } => format!("{member} on {}", self.element),
            SkipFacet::PropertyDecoration { property, member } => {
                format!("{member} on {}.{}", self.element, property.id)
            }
            SkipFacet::Unrepresentable { property, what } => {
                format!(
                    "{what} {}.{} (not representable)",
                    self.element, property.id
                )
            }
            SkipFacet::EmptyElement => {
                format!("element type {} has no representable content", self.element)
            }
            SkipFacet::AmbiguousType => format!(
                "relationship type {} is declared by multiple entries, none of which is applied",
                self.element
            ),
            SkipFacet::Cardinality { end } => format!("cardinality on {}.{end}", self.element),
        }
    }
}

/// The answer's own ordering (ADR-0826): by message first — the
/// reference's sort — with the full report as the deterministic
/// tiebreak, so equal reports sort adjacent for the dedup. Equality is
/// the ordering's: two reports answering identical cells compare
/// equal, whatever their facet.
impl Ord for SkipReport {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.message()
            .cmp(&other.message())
            .then_with(|| self.element.cmp(&other.element))
            .then_with(|| self.property().cmp(&other.property()))
            .then_with(|| self.kind().cmp(&other.kind()))
    }
}

impl PartialOrd for SkipReport {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for SkipReport {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for SkipReport {}

/// The conversion's result: the compiled CIP-176 body and the skip
/// reports — the constructs the conversion left out, each one
/// structured report, distinct and sorted by message (ADR-0826).
#[derive(Debug, Clone, PartialEq)]
pub struct GraphTypeMapping {
    /// The compiled graph-type body, in the parser's canonical form.
    pub body: GraphTypeBody,
    /// What the conversion skipped, distinct and sorted by message.
    pub skipped: Vec<SkipReport>,
}

/// Compile a decoded ontology document into the CIP-176 graph-type
/// body `db.ontology.apply` sets on the database, together with the
/// conversion's skip reports (ADR-0226 §2, ADR-0364 §5, ADR-0487 §3,
/// ADR-0667, ADR-0668, ADR-0744 §4).
///
/// Relationship entries are converted first — an endpoint that resolves
/// to no node is a relationship's own failure — then node entries; the
/// body's element order is each map's document order.
///
/// # Errors
///
/// [`OntologyError::Mapping`] when the document is spec-valid but the
/// graph-type body cannot express it: a node entry with no identifying
/// label, two node entries sharing one identifying label (ADR-0668), a
/// relationship entry with the empty-string type, an endpoint naming no
/// `nodes` entry or carrying a label the referenced node does not have,
/// a relationship entry restating an earlier entry's resolved endpoint
/// pair with a different declaration (ADR-0668), a `PROPERTY_TYPE`
/// constraint, an `EXISTS` constraint covering several properties, a
/// constraint property the owner does not declare, an empty property
/// name that would be declared or asserted, two properties resolving to
/// one name, or a non-positive vector dimension (ADR-0364 §5.4).
pub fn to_graph_type_body(doc: &GraphModel) -> Result<GraphTypeMapping, OntologyError> {
    let mut skipped: Vec<SkipReport> = Vec::new();
    let mut constraints: Vec<GraphTypeConstraintSpec> = Vec::new();
    // Finalize edge specs after node compilation so endpoints naming a
    // dropped node (no representable content) emit plain label
    // references (`implies: false`) instead of naming an undeclared
    // node type.
    let compiled_edges = compile_relationship_types(doc, &mut skipped, &mut constraints)?;
    let node_types = compile_node_types(doc, &mut skipped, &mut constraints)?;
    let declared_node_labels: HashSet<&SmallName> = node_types
        .iter()
        .map(|spec| &spec.identifying_label)
        .collect();
    let edge_types = compiled_edges
        .into_iter()
        .map(|edge| edge.into_spec(&declared_node_labels))
        .collect();

    // The mapper's one reported shape (ADR-0826): distinct, sorted by
    // message — the reference's ordering — through the report's own
    // `Ord` (message first, the full report as the tiebreak), so equal
    // reports sort adjacent for the dedup.
    skipped.sort();
    skipped.dedup();

    Ok(GraphTypeMapping {
        body: GraphTypeBody {
            node_types,
            edge_types,
            constraints,
            drop_constraint_names: Vec::new(),
        },
        skipped,
    })
}

/// The node half of the conversion: one node type spec per entry with
/// the duplicate-label gate (ADR-0668) and the all-unrepresentable
/// drop verdict — a node entry whose content is all unrepresentable
/// (no property declarations, not even `ANY NOT NULL` ones, and no
/// implied labels) has no node type spec to build: the element type is
/// dropped with a skip report, and its constraints stay as definitions
/// on the label. The answer is the compiled node type specs; the
/// constraint definitions accumulate into `constraints`.
fn compile_node_types(
    doc: &GraphModel,
    skipped: &mut Vec<SkipReport>,
    constraints: &mut Vec<GraphTypeConstraintSpec>,
) -> Result<Vec<GraphTypeNodeTypeSpec>, OntologyError> {
    let mut node_types = Vec::with_capacity(doc.nodes.len());
    // The identifying label → first declaring entry key: the duplicate
    // gate and the refusal's named declarer in one table (ADR-0668).
    let mut declared_labels: HashMap<&str, &str> = HashMap::with_capacity(doc.nodes.len());
    for (key, entry) in &doc.nodes {
        let label = entry
            .labels
            .identifier
            .as_deref()
            .ok_or_else(|| no_identifying_label(key))?;
        // One label, one node type (ADR-0668): a node type's identity
        // is its identifying label, so a second entry declaring a
        // declared label is a duplicate the mapping refuses by name —
        // never a body the graph-type validation would refuse late and
        // generically.
        if let Some(first) = declared_labels.insert(label, key.as_str()) {
            return Err(ElementKind::Node.mapping(
                key,
                format_args!(
                    "restates the identifying label of node '{}' ({}); one label, one \
                     node type",
                    first, label
                ),
            ));
        }
        let element = Element::of_node(key, entry);
        // The one element-compilation prelude: declarations and every
        // element-level skip report (the optional labels included,
        // ADR-0667).
        let declarations = element.compile(ElementDecorations::of_node(entry), skipped)?;
        // The compiled-or-dropped verdict, consumed once: the spec is
        // pushed here when the entry has representable content, and
        // the constraint target's `implies` is derived from the same
        // match — a dropped element's constraints stay as definitions
        // on the label, aimed without implying a declared node type.
        let target = if declarations.is_empty() && entry.labels.implied.is_empty() {
            skipped.push(SkipReport::empty_element(key));
            label_ref(label, false)
        } else {
            node_types.push(GraphTypeNodeTypeSpec {
                alias: None,
                identifying_label: SmallName::from_name(label),
                implied_labels: entry
                    .labels
                    .implied
                    .iter()
                    .map(|l| SmallName::from_name(l.as_str()))
                    .collect(),
                properties: declarations,
            });
            label_ref(label, true)
        };
        constraints.extend(element.constraint_specs(target)?);
    }
    Ok(node_types)
}

/// The mapping error for a node entry with no identifying label — the
/// one construction the endpoint resolution and the node loop share (a
/// spec-valid node can lack one; the converter fails it, ADR-0364
/// §5.4), composed through the one node Mapping envelope.
fn no_identifying_label(node_id: &str) -> OntologyError {
    ElementKind::Node.mapping(node_id, "has no identifying label.")
}

/// An endpoint or constraint label reference in the parser's canonical
/// `(:Label =>)` shape: no alias, and `implies` set when the reference
/// names a declared element type.
fn label_ref(label: impl Into<SmallName>, implies: bool) -> GraphTypeElementRef {
    GraphTypeElementRef::InSitu {
        alias: None,
        label: label.into(),
        implies,
    }
}
