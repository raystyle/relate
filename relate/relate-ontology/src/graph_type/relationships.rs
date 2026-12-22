//! The relationship half of the ontology → graph-type conversion
//! (ADR-0226 §2, ADR-0668): endpoint resolution, per-type grouping and
//! restatement validation, cardinality skip reporting, and deferred
//! endpoint finalization against the body's surviving node types.
//!
//! [`compile_relationship_types`] validates every relationship entry's
//! type and endpoints before node compilation runs (so an endpoint
//! resolving to no node is reported as the relationship's own failure)
//! and returns [`CompiledEdge`] values awaiting [`CompiledEdge::into_spec`]
//! once `compile_node_types` knows which node entries survived.

use std::collections::HashSet;

use indexmap::IndexMap;
use ontology_graph_spec::model::node::Node;
use ontology_graph_spec::model::relationship::{Relationship, RelationshipTarget};
use ontology_graph_spec::model::GraphModel;
use relate_names::SmallName;
use relate_parser::{GraphTypeConstraintSpec, GraphTypeEdgeTypeSpec, GraphTypePropertyType};

use super::element::{Element, ElementDecorations, ElementKind};
use super::{label_ref, no_identifying_label, SkipReport};
use crate::OntologyError;

/// One relationship type's compiled declaration prior to finalizing its
/// endpoint references against the body's declared node types: the
/// relationship type name, its resolved endpoint pair, and its compiled
/// property declarations.
pub(super) struct CompiledEdge<'a> {
    rel_type: &'a str,
    pair: ResolvedPair<'a>,
    properties: Vec<GraphTypePropertyType>,
}

impl CompiledEdge<'_> {
    /// Finalize this edge declaration into a CIP-176 edge type spec: an
    /// endpoint that referenced a `nodes` entry implies a declared node
    /// type iff that node survived into `declared_node_labels` — a
    /// dropped node (no representable content) stays a plain label
    /// reference (`implies: false`).
    pub(super) fn into_spec(
        self,
        declared_node_labels: &HashSet<&SmallName>,
    ) -> GraphTypeEdgeTypeSpec {
        let endpoint_ref = |end: ResolvedEndpoint<'_>| {
            let label = SmallName::from_name(end.label);
            let implies = end.references_node && declared_node_labels.contains(&label);
            label_ref(label, implies)
        };
        GraphTypeEdgeTypeSpec {
            alias: None,
            identifying_label: SmallName::from_name(self.rel_type),
            properties: self.properties,
            source: endpoint_ref(self.pair.from),
            target: endpoint_ref(self.pair.to),
        }
    }
}

/// One relationship entry's record in its type's group (ADR-0668): the
/// declaring entry's id, the entry, and its resolved endpoint pair —
/// named, so the group's consumers read fields instead of counting
/// tuple positions.
struct TypeRecord<'a> {
    /// The entry's id in the document's map.
    key: &'a str,
    /// The declaring entry.
    entry: &'a Relationship,
    /// The entry's resolved endpoint pair.
    pair: ResolvedPair<'a>,
}

/// The relationship half of the conversion (ADR-0668): every entry's
/// endpoints resolved and grouped by the entry's type, then the
/// per-type declaration verdict — a type's resolved endpoint pairs
/// decide whether it defines a graph type, and the verdict is reached
/// before any payload compiles, so a skipped type's declarations never
/// refuse the document. The groups keep first-declaration order, so
/// the body's edge order is the entries' document order. The answer is
/// the compiled edge declarations awaiting endpoint finalization
/// against the declared node types; the constraint definitions
/// accumulate into `constraints`.
pub(super) fn compile_relationship_types<'a>(
    doc: &'a GraphModel,
    skipped: &mut Vec<SkipReport>,
    constraints: &mut Vec<GraphTypeConstraintSpec>,
) -> Result<Vec<CompiledEdge<'a>>, OntologyError> {
    let mut edges = Vec::with_capacity(doc.relationships.len());
    let mut by_type: IndexMap<&'a str, Vec<TypeRecord<'a>>> =
        IndexMap::with_capacity(doc.relationships.len());
    for (key, entry) in &doc.relationships {
        // The published schema requires the `type` member and the
        // library's decode enforces it; the empty-string spelling is
        // the one form that still reaches the converter, and it fails
        // here naming the entry.
        if entry.r#type.is_empty() {
            return Err(ElementKind::Relationship.mapping(key, "has no type."));
        }
        let pair = ResolvedPair {
            from: endpoint(key, "from", &entry.from, &doc.nodes)?,
            to: endpoint(key, "to", &entry.to, &doc.nodes)?,
        };
        by_type
            .entry(entry.r#type.as_str())
            .or_default()
            .push(TypeRecord {
                key: key.as_str(),
                entry,
                pair,
            });
    }
    for (rel_type, records) in &by_type {
        if let Some(edge) = compile_declared_type(rel_type, records, skipped, constraints)? {
            edges.push(edge);
        }
    }
    Ok(edges)
}

/// One type group's decision (ADR-0668): returns `Ok(None)` (after
/// pushing the type-level skip report) when the type is declared across
/// more than one distinct resolved endpoint pair; refuses conflicting
/// restatements of the same pair; otherwise pushes the pair's compiled
/// constraints into `constraints` and returns `Ok(Some(CompiledEdge))`
/// (an identical restatement compiles once). The group's records arrive
/// in document order, so the first is the pair's declaration and each
/// later record of the same pair restates it — the first entry's
/// spelling is the one the spec carries.
fn compile_declared_type<'a>(
    rel_type: &'a str,
    records: &[TypeRecord<'a>],
    skipped: &mut Vec<SkipReport>,
    constraints: &mut Vec<GraphTypeConstraintSpec>,
) -> Result<Option<CompiledEdge<'a>>, OntologyError> {
    // A group is created by a push, so it is never empty.
    let (first, rest) = records
        .split_first()
        .expect("a group is created by a push, so it is never empty");
    if rest
        .iter()
        .any(|record| record.pair.labels() != first.pair.labels())
    {
        // Several distinct pairs (ADR-0668): the type defines no graph
        // type at all — no spec, no endpoint, property or constraint
        // rows — and the type-level report is the type's one skip
        // entry, an `AMBIGUOUS_RELATIONSHIP_TYPE` report on the type
        // itself (ADR-0826).
        skipped.push(SkipReport::ambiguous_type(rel_type));
        return Ok(None);
    }
    let declaration = compiled_payload(first.key, rel_type, first.entry, skipped)?;
    for record in rest {
        let restated = compiled_payload(record.key, rel_type, record.entry, skipped)?;
        if restated != declaration {
            return Err(ElementKind::Relationship.mapping(
                record.key,
                format_args!(
                    "restates the endpoint pair of relationship '{}' ({} from {} to {}) \
                     with a different declaration; one endpoint pair, one declaration",
                    first.key, rel_type, first.pair.from.label, first.pair.to.label
                ),
            ));
        }
    }
    constraints.extend(declaration.constraints);
    Ok(Some(CompiledEdge {
        rel_type,
        pair: first.pair,
        properties: declaration.properties,
    }))
}

/// The compiled payload of one relationship declaration (ADR-0668):
/// the entry's property declarations and constraint specs — the one
/// structural comparison an identical restatement must match, so a
/// field added to the compiled declaration joins the identity by
/// construction. The entry's descriptive fields contribute their skip
/// entries on the way: neither a declaration's nor a restatement's are
/// applied, so each reports under its own id.
fn compiled_payload(
    key: &str,
    rel_type: &str,
    entry: &Relationship,
    skipped: &mut Vec<SkipReport>,
) -> Result<PairPayload, OntologyError> {
    let element = Element::of_relationship(key, entry);
    // The one element-compilation prelude — the entry's endpoint
    // cardinalities report through the decorations prelude it carries.
    let properties = element.compile(ElementDecorations::of_relationship(entry), skipped)?;
    Ok(PairPayload {
        properties,
        constraints: element.constraint_specs(label_ref(rel_type, true))?,
    })
}

/// The compiled payload of one declaration (ADR-0668): the entry's
/// property declarations and constraint specs, the unit the
/// restatement policy compares.
#[derive(PartialEq)]
struct PairPayload {
    properties: Vec<GraphTypePropertyType>,
    constraints: Vec<GraphTypeConstraintSpec>,
}

/// One resolved relationship endpoint (ADR-0668): the label the target
/// resolves to, and whether the target referenced a `nodes` entry
/// (which emits `implies: true` iff that node entry survives into the
/// body's declared node types).
#[derive(Clone, Copy)]
struct ResolvedEndpoint<'a> {
    label: &'a str,
    references_node: bool,
}

/// One relationship entry's resolved endpoint pair (ADR-0668): the two
/// resolved endpoints — the pair an entry declares, the restatement
/// policy's key and the per-type declaration count's unit.
#[derive(Clone, Copy)]
struct ResolvedPair<'a> {
    from: ResolvedEndpoint<'a>,
    to: ResolvedEndpoint<'a>,
}

impl ResolvedPair<'_> {
    /// The pair's identity (ADR-0668): the two endpoint labels — two
    /// spellings of one endpoint (a node reference and a label-only
    /// reference naming the same label) resolve to the same endpoint,
    /// and whether the target named a node entry is an artifact of the
    /// spelling, not of the endpoint.
    fn labels(&self) -> (&str, &str) {
        (self.from.label, self.to.label)
    }
}

/// The endpoint references' carried-string rule — the one deliberate
/// divergence from the element decorations' empty-only `carried` (in
/// `element.rs`): whitespace-only `node` and `label` values count as
/// absent (the crate's model carries both as plain strings, empty
/// meaning absent), so a blank reference never resolves as a name. The
/// rules are named differently so the divergence is visible at every
/// call site.
fn carried_trimmed(value: &str) -> Option<&str> {
    (!value.trim().is_empty()).then_some(value)
}

/// One resolved relationship endpoint: a target naming a node resolves
/// to that node's identifying label (a label the target also carries
/// must spell it exactly), a label-only target is a plain label
/// reference with no declared-type implication, and a target with
/// neither names no node at all. Endpoint references resolve through
/// the document's own `nodes` map — it is keyed by the entry id
/// already, so no second index is built over it.
fn endpoint<'a>(
    rel_id: &str,
    end: &str,
    target: &'a RelationshipTarget,
    nodes: &'a IndexMap<String, Node>,
) -> Result<ResolvedEndpoint<'a>, OntologyError> {
    // The unknown-node refusal, composed through the one relationship
    // Mapping envelope.
    let unknown = |node_id: &str| {
        ElementKind::Relationship.mapping(
            rel_id,
            format_args!("references unknown '{end}' node '{node_id}'."),
        )
    };
    // The two-field decision in one match — the node reference and the
    // label, each carried or absent (whitespace-only counts as
    // absent): a named node with an optional exact label, a label-only
    // reference, or neither.
    match (
        carried_trimmed(&target.node),
        carried_trimmed(&target.label),
    ) {
        // The node reference resolves first, before the label check: a
        // target naming a node maps to that node's identifying label
        // (an explicit label must spell it exactly).
        (Some(node_id), label) => {
            let node = nodes.get(node_id).ok_or_else(|| unknown(node_id))?;
            let identifier = node
                .labels
                .identifier
                .as_deref()
                .ok_or_else(|| no_identifying_label(node_id))?;
            // A carried label has exactly one effect — it must spell
            // the resolved identifier — so it is one guard: the
            // refusal names the label it refused, and the
            // carried/absent split stays visible in the tuple match
            // above.
            if let Some(label) = label.filter(|label| *label != identifier) {
                return Err(ElementKind::Relationship.mapping(
                    rel_id,
                    format_args!(
                        "references '{end}' node '{node_id}' with label '{label}', \
                         which the node does not have."
                    ),
                ));
            }
            Ok(ResolvedEndpoint {
                label: identifier,
                references_node: true,
            })
        }
        // A label-only target: a plain label reference with no
        // declared-type implication.
        (None, Some(label)) => Ok(ResolvedEndpoint {
            label,
            references_node: false,
        }),
        // Neither: the target names no node and no label — the
        // published schema accepts the empty target, and the body
        // cannot express an endpoint that names nothing, so the
        // refusal is the target's own, naming the entry, the end and
        // the rule.
        (None, None) => Err(ElementKind::Relationship.mapping(
            rel_id,
            format_args!(
                "has a '{end}' target naming neither a node nor a label; a target names \
                 a node or a label"
            ),
        )),
    }
}
