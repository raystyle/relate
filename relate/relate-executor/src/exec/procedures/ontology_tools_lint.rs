//! Set-time validation and linting of Ontology Graph Spec 2.0.0 tools for
//! `db.ontology.set`: hard-rejects collisions with reserved built-in MCP tool
//! names and emits query notifications for catalog or query warnings.

use std::collections::HashSet;

use relate_core::{Error, PreviewFeatures, Result};
use relate_model::wire::{Notification, NotificationKind};
use relate_ontology::{GraphModel, OntologyToolCatalog, ResolvedTool};
use relate_planner::{
    is_write, plan, plan_missing_parameters_where, plan_parameter_names, query_type, LogicalPlan,
    QueryType,
};

use crate::graph::Graph;
use crate::overlay::ExecGraph;

fn push_lint(graph: &ExecGraph<'_>, kind: NotificationKind, description: String) {
    graph.push_notification(Notification::new(kind, description));
}

/// Validate reserved tool names (fail closed) and push non-fatal tool lint
/// notifications onto `graph`.
pub(super) fn validate_and_lint_ontology_tools(
    graph: &ExecGraph<'_>,
    model: &GraphModel,
) -> Result<()> {
    let catalog = OntologyToolCatalog::from_model(model);
    catalog
        .check_reserved_names()
        .map_err(|err| Error::argument_error(err.to_string()))?;

    for warning in catalog.warnings() {
        push_lint(graph, warning.notification_kind(), warning.to_string());
    }

    let preview = graph.preview();
    let base = graph.base();
    for tool in catalog.tools() {
        lint_tool(graph, tool, preview, base);
    }
    Ok(())
}

fn lint_tool(graph: &ExecGraph<'_>, tool: &ResolvedTool, preview: PreviewFeatures, base: &Graph) {
    let lowered = match relate_front::parse_and_lower_statement_with_preview(&tool.query, preview) {
        Ok(lowered) => lowered,
        Err(err) => {
            push_lint(
                graph,
                NotificationKind::OntologyToolInvalidQuery,
                format!(
                    "ontology tool '{}' has an invalid Cypher query: {err}",
                    tool.name
                ),
            );
            return;
        }
    };
    let mut is_write_proc = |name: &str| crate::call_is_write(base, name);
    let logical = match plan(lowered.query, &mut is_write_proc) {
        Ok(logical) => logical,
        Err(err) => {
            push_lint(
                graph,
                NotificationKind::OntologyToolInvalidQuery,
                format!("ontology tool '{}' failed query planning: {err}", tool.name),
            );
            return;
        }
    };
    let qtype = query_type(
        &logical,
        &std::collections::BTreeMap::new(),
        &mut is_write_proc,
    );
    // Conservative check alongside `query_type` (ADR-0937): `query_type`
    // classifies dead writes and read-only `LOAD CSV` as `Read` to match
    // Neo4j, while `is_write` keeps the conservative write-route view, and
    // `query_type` covers write procedures that `is_write` ignores.
    if tool.is_read_only() && (qtype != QueryType::Read || is_write(&logical)) {
        let classification = if qtype != QueryType::Read {
            qtype.as_str()
        } else {
            "write-routed"
        };
        push_lint(
            graph,
            NotificationKind::OntologyToolReadQueryMutates,
            format!(
                "ontology tool '{}' is declared CANONICAL_READ_QUERY but classifies as '{}'",
                tool.name, classification
            ),
        );
    }
    lint_tool_parameters(graph, tool, &logical);
}

fn lint_tool_parameters(graph: &ExecGraph<'_>, tool: &ResolvedTool, logical: &LogicalPlan) {
    for param_name in
        plan_missing_parameters_where(logical, |name| tool.parameters.contains_key(name))
    {
        push_lint(
            graph,
            NotificationKind::OntologyToolParameterMismatch,
            format!(
                "ontology tool '{}' references undeclared parameter '${param_name}'",
                tool.name
            ),
        );
    }
    let referenced: HashSet<&str> = plan_parameter_names(logical).into_iter().collect();
    for declared in tool.parameters.keys() {
        if !referenced.contains(declared.as_str()) {
            push_lint(
                graph,
                NotificationKind::OntologyToolParameterMismatch,
                format!(
                    "ontology tool '{}' declares unused parameter '{declared}'",
                    tool.name
                ),
            );
        }
    }
}
