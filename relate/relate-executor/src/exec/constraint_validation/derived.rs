//! The derived-constraint scan (ADR-0226 §3, ADR-0837): every
//! constraint a graph type derives, checked over the whole graph through
//! the validator's one per-constraint scan — `db.ontology.apply`'s
//! validate-first refusal, and the typed first violation a loaded store
//! names by its own keys.

use relate_catalog::ConstraintDef;
use relate_core::{Error, Result};
use relate_model::EntityKind;

use super::ConstraintCheck;
use crate::overlay::ExecGraph;

/// ADR-0226 §3 — `db.ontology.apply`'s validate-first scan: check the
/// calling transaction's captured `neo4j` snapshot (the overlay view, so
/// the transaction's own writes count too) against every constraint the
/// resulting graph type derives, BEFORE any catalog redo is written. The
/// first violation — constraints in derivation order, entities in
/// ascending id order — fails the statement with a data-violation error
/// naming the constraint and the offending element's element id. On
/// success the caller runs the ordinary `ALTER CURRENT GRAPH TYPE SET`
/// catalog sync unchanged.
pub(crate) fn validate_derived_constraints(
    graph: &ExecGraph<'_>,
    derived: &[crate::graph_type::DerivedConstraint],
) -> Result<()> {
    match first_derived_violation(graph, derived)? {
        None => Ok(()),
        Some(violation) => Err(violation.apply_error(graph)),
    }
}

/// The validate-first scan over a loaded graph (ADR-0837): the first
/// element of `graph` that breaks a constraint its current graph type
/// derives, in [`validate_derived_constraints`]'s order — the same scan
/// `db.ontology.apply` runs, answered typed so a folder store's open can
/// name the element by its codec key instead of its element id.
pub fn graph_type_violation(graph: &ExecGraph<'_>) -> Result<Option<GraphTypeViolation>> {
    let current = graph.show_schema()?.data.current_graph_type.to_body();
    let derived = crate::graph_type::derive_constraints_typed(&current)?;
    first_derived_violation(graph, &derived)
}

/// One element breaking a graph type's derived constraint: the
/// constraint, the element, the constrained properties and the declared
/// property type (for a property-type rule), and the broken rule's
/// detail.
#[derive(Debug, Clone)]
pub struct GraphTypeViolation {
    pub constraint: String,
    pub entity: EntityKind,
    pub id: i64,
    pub properties: Vec<String>,
    pub property_type: Option<String>,
    pub detail: String,
}

/// The violation as a refusal renders it, element aside: the
/// constrained properties with the declared type, the constraint, then
/// the broken rule's detail — `property 'a', 'b' :: STRING, constraint
/// 'c': <detail>`.
impl std::fmt::Display for GraphTypeViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.properties.is_empty() {
            let names: Vec<String> = self
                .properties
                .iter()
                .map(|name| format!("'{name}'"))
                .collect();
            write!(f, "property {}", names.join(", "))?;
            if let Some(ty) = &self.property_type {
                write!(f, " :: {ty}")?;
            }
            f.write_str(", ")?;
        }
        write!(f, "constraint '{}': {}", self.constraint, self.detail)
    }
}

impl GraphTypeViolation {
    /// ADR-0226 §3's data-violation error: names the constraint and the
    /// offending element's element id, and carries the underlying rule
    /// failure's message.
    fn apply_error(&self, graph: &ExecGraph<'_>) -> Error {
        let namespace = graph.namespace();
        let element_id = match self.entity {
            EntityKind::Node => relate_core::node_element_id(self.id, namespace),
            EntityKind::Relationship => relate_core::rel_element_id(self.id, namespace),
        }
        .unwrap_or_else(|| self.id.to_string());
        Error::semantic(format!(
            "ConstraintValidationFailed: `{}` violated by element `{element_id}`: {}",
            self.constraint, self.detail
        ))
    }
}

/// The first violation of `derived`: constraints in derivation order,
/// entities in ascending id order.
fn first_derived_violation(
    graph: &ExecGraph<'_>,
    derived: &[crate::graph_type::DerivedConstraint],
) -> Result<Option<GraphTypeViolation>> {
    for derived_constraint in derived {
        let crate::graph_type::DerivedConstraint { constraint, entity } = derived_constraint;
        let def = ConstraintDef::from_model(constraint, *entity);
        let check = ConstraintCheck::new(&def)?;
        if let Some((id, failure)) = check.first_failure(graph)? {
            return Ok(Some(GraphTypeViolation {
                constraint: def.name.clone(),
                entity: *entity,
                id,
                properties: def.properties.clone(),
                property_type: def.property_type.clone(),
                detail: failure.detail(),
            }));
        }
    }
    Ok(None)
}
