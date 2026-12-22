//! Index, constraint, and database schema-mutating catalog commands
//! extracted from `execute_catalog`. Each returns the statement's final
//! rows. The graph-type commands live in the sibling `graph_type_schema`.

use std::collections::BTreeMap;
use std::str::FromStr;

use relate_catalog::ConstraintDef;
use relate_core::{Error, Result, Value};
use relate_model::ConstraintType;

use crate::overlay::ExecGraph;
use crate::redo::RedoOp;
use crate::row::Row;

use super::catalog::schema_name_value;
use super::ddl::push_index_detail;
use super::ddl_options::{index_label, resolve_index_options};
use super::schema_conflict::{constraint_create_gate, index_conflict_gate, Gate, IndexFacts};

pub(crate) fn catalog_create_index(
    graph: &ExecGraph<'_>,
    c: &relate_parser::CreateIndexClause,
    rows: Vec<Row>,
    params: &BTreeMap<String, Value>,
) -> Result<Vec<Row>> {
    let name = match &c.name {
        Some(name) => schema_name_value(name, params)?,
        None => IndexFacts::generated_name(c),
    };
    // The OPTIONS shape resolves before the conflict gate, mirroring the
    // constraint twin (ADR-0489): Neo4j rejects the statement's shape at
    // compile time, so an `IF NOT EXISTS`/equivalent-rule skip can never
    // mask an invalid property count or OPTIONS map.
    let options = resolve_index_options(graph, c, params)?;
    // The conflict family is one named gate (shared with the legacy IR fast
    // path); the detail/create tail stays here.
    let facts = IndexFacts::from_clause(c, name.clone());
    if matches!(index_conflict_gate(graph, &facts)?, Gate::Skip(_)) {
        return Ok(rows);
    }

    // Catalog records own String text (ADR-0509: catalog-facing storage
    // stays string-keyed); the parsed names render once, at this feed.
    // Already validated ahead of the conflict gate (`validate_index_target`),
    // so this resolves the label through the same one rule.
    let label = index_label(c)?;
    let joined = c
        .properties
        .iter()
        .map(|property| property.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let property = crate::redo::legacy_property_encoding(&joined, c.kind.into(), &name);
    push_index_detail(graph, &name, facts.to_detail(), &options);
    graph.create_named_index(name, label, property)?;
    Ok(rows)
}

pub(crate) fn catalog_drop_index(
    graph: &ExecGraph<'_>,
    c: &relate_parser::DropIndexClause,
    rows: Vec<Row>,
    params: &BTreeMap<String, Value>,
) -> Result<Vec<Row>> {
    let name = schema_name_value(&c.name, params)?;
    // The drop policy (constraint-owned rejection, `IF EXISTS`, the
    // live-verified not-found message) is one place: the legacy IR path's
    // `exec_drop_index` owns it, and both spellings delegate there.
    super::ddl::exec_drop_index(graph, c.if_exists, &relate_ir::DropIndexTarget::Name(name))?;
    Ok(rows)
}

/// The catalog definition a `CREATE CONSTRAINT` clause declares, built once
/// for the execution handler and the `EXPLAIN` note: the single-property
/// shape check, the kind tag parsed (an unknown tag is a semantic error, so
/// the `CatalogDerivedConstraint` redo op can never be silently skipped),
/// the property type rendered and validated, and the name resolved — the
/// clause's own (`declared_name`) or the engine-generated form.
pub(crate) fn constraint_def(
    c: &relate_parser::CreateConstraintClause,
    declared_name: Option<String>,
) -> Result<(ConstraintDef, ConstraintType)> {
    if c.property_type.is_some() && c.properties.len() != 1 {
        return Err(Error::syntax(
            "InvalidConstraintSyntax: only single property IS TYPED constraints are supported",
        ));
    }
    // Parse the constraint kind tag once, up front: an unknown tag is a
    // semantic error (fail closed), so the `CatalogDerivedConstraint` redo
    // op can never be silently skipped after constraint creation.
    let constraint_type = ConstraintType::from_str(&c.constraint_type).map_err(Error::semantic)?;
    let property_type = match &c.property_type {
        Some(ty) => {
            let canon = relate_parser::type_expr_to_canon(ty);
            // ADR-0489: Neo4j's front-end property-type rules surface as
            // `SyntaxError` (its `SemanticError.*` constructors raise a
            // SyntaxException), so the same class applies here.
            relate_parser::validate_property_type_expr(ty)
                .map_err(|error| Error::syntax(error.clone()))?;
            Some(relate_parser::render_canon(&canon))
        }
        None => None,
    };
    let name = declared_name.unwrap_or_else(|| {
        let joined = c
            .properties
            .iter()
            .map(|property| property.to_string())
            .collect::<Vec<_>>()
            .join("_");
        format!("constraint_{}_{}_{}", c.constraint_type, c.label, joined)
    });
    let def = ConstraintDef {
        name,
        relationship: c.entity_type == relate_parser::SchemaEntityType::Relationship,
        // Catalog-facing String feeds: every parsed name renders once.
        label: c.label.to_string(),
        properties: c
            .properties
            .iter()
            .map(|property| property.to_string())
            .collect(),
        kind: c.constraint_type.clone(),
        property_type,
        enforced_label: c.enforced_label.as_ref().map(|label| label.to_string()),
    };
    Ok((def, constraint_type))
}

pub(crate) fn catalog_create_constraint(
    graph: &ExecGraph<'_>,
    c: &relate_parser::CreateConstraintClause,
    rows: Vec<Row>,
    params: &BTreeMap<String, Value>,
) -> Result<Vec<Row>> {
    let declared_name = match &c.name {
        Some(name) => Some(schema_name_value(name, params)?),
        None => None,
    };
    let (def, constraint_type) = constraint_def(c, declared_name)?;
    // The OPTIONS shape and the conflict policy are one named gate
    // (`constraint_create_gate`, whose first step is
    // `validate_constraint_options`); this function stays the definition
    // construction plus the creation half.
    if matches!(
        constraint_create_gate(graph, c, &def, constraint_type, params)?,
        Gate::Skip(_)
    ) {
        return Ok(rows);
    }
    // The theater record derives from the same def the catalog install
    // consumes (one constraint shape per statement); the core pushes it
    // between the constraint row and the backing index.
    let derived_record = def
        .enforced_label
        .is_some()
        .then(|| def.to_model(constraint_type));
    super::ddl::create_constraint_core(graph, def, derived_record)?;
    Ok(rows)
}

pub(crate) fn catalog_drop_constraint(
    graph: &ExecGraph<'_>,
    c: &relate_parser::DropConstraintClause,
    rows: Vec<Row>,
    params: &BTreeMap<String, Value>,
) -> Result<Vec<Row>> {
    let name = schema_name_value(&c.name, params)?;
    let state = graph.show_schema()?;
    let is_dependent = state
        .data
        .derived_constraints
        .get(&name)
        .is_some_and(|constraint| {
            crate::graph_type::classify_constraint(
                &state.data.current_graph_type.to_body(),
                constraint,
            ) == relate_model::ConstraintClassification::Dependent
        });
    if is_dependent {
        return Err(Error::execution(
            "DependentConstraintManagedIndividually: dependent constraints cannot be dropped",
        ));
    }
    super::ddl::exec_drop_constraint(graph, &name, c.if_exists)?;
    Ok(rows)
}

pub(crate) fn catalog_alter_database(
    graph: &ExecGraph<'_>,
    c: &relate_parser::AlterDatabaseClause,
    rows: Vec<Row>,
    params: &BTreeMap<String, Value>,
) -> Result<Vec<Row>> {
    let name = schema_name_value(&c.name, params)?;
    // ADR-0116 §1/§2: namespace names match case-insensitively; an
    // unknown name fails with CE's text unless `IF EXISTS` makes the
    // command a no-op. ADR-0830: a hidden namespace does not resolve,
    // so it is indistinguishable from an unknown name here — same
    // branch, same text, same `IF EXISTS` no-op.
    let Some(ns) = relate_core::Namespace::parse(&name) else {
        if c.if_exists {
            return Ok(rows);
        }
        return Err(relate_core::ce_messages::alter_unknown_database(&name));
    };
    let canonical = ns.as_str();
    let state = graph.show_schema()?;
    let composite = state.databases[&ns].composite;
    let language = c.default_language;
    // ADR-0584 (narrowing ADR-0116 §2): the one admitted default language
    // (`SUPPORTED_CYPHER_VERSION`) is accepted; every other integer fails
    // the command with the same authored unsupported-version error the
    // statement preamble raises, here at command execution -- where the
    // value is checked (CIP-170: an unsupported value inside
    // `DEFAULT LANGUAGE` is a runtime data exception, not a compile-time
    // syntax error).
    if language != relate_parser::error::SUPPORTED_CYPHER_VERSION {
        return Err(Error::semantic(
            relate_parser::error::unsupported_cypher_version_message(language),
        ));
    }
    graph.push_catalog_redo(RedoOp::PutDatabase {
        name: canonical.to_string(),
        language,
        composite,
    });
    Ok(rows)
}
