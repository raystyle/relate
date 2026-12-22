//! Tool catalog extraction, naming/sanitization/truncation, and collision policy.

use std::fmt;

use indexmap::IndexMap;
use ontology_graph_spec::model::tool::Tool;
use ontology_graph_spec::model::GraphModel;
use relate_model::mcp_tools::is_reserved_product_mcp_tool_name;
use relate_model::wire::NotificationKind;
use thiserror::Error;

use super::search::{search_tools, ToolSearchQuery};
use super::types::{ResolvedTool, ToolScope};

/// Maximum resolved tool name length permitted by the MCP tool name contract.
pub const MAX_TOOL_NAME_LEN: usize = 64;

/// Whether `ch` is permitted verbatim in a resolved MCP tool name (`[a-zA-Z0-9_-]`).
pub fn is_valid_tool_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

/// How a raw tool name was adjusted to satisfy the MCP tool name contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NameAdjustment {
    Sanitized,
    Truncated,
    SanitizedAndTruncated,
}

impl NameAdjustment {
    pub fn describe(self) -> String {
        match self {
            Self::Sanitized => "sanitized to match [a-zA-Z0-9_-]".to_owned(),
            Self::Truncated => format!("truncated to {MAX_TOOL_NAME_LEN} characters"),
            Self::SanitizedAndTruncated => {
                format!("sanitized and truncated to {MAX_TOOL_NAME_LEN} characters")
            }
        }
    }
}

/// Non-fatal catalog warning emitted while resolving ontology tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogWarning {
    NameSanitized {
        resolved_name: String,
        raw_name: String,
        scope: ToolScope,
        adjustment: NameAdjustment,
    },
    NameCollision {
        resolved_name: String,
        kept_id: String,
        kept_scope: ToolScope,
        skipped_id: String,
        skipped_scope: ToolScope,
    },
}

impl CatalogWarning {
    /// Query notification kind corresponding to this catalog warning.
    pub fn notification_kind(&self) -> NotificationKind {
        match self {
            Self::NameCollision { .. } => NotificationKind::OntologyToolNameCollision,
            Self::NameSanitized { .. } => NotificationKind::OntologyToolNameSanitized,
        }
    }
}

impl fmt::Display for CatalogWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameSanitized {
                resolved_name,
                raw_name,
                scope,
                adjustment,
            } => write!(
                f,
                "ontology tool '{raw_name}' ({scope}) was {} as '{resolved_name}'",
                adjustment.describe()
            ),
            Self::NameCollision {
                resolved_name,
                kept_id,
                kept_scope,
                skipped_id,
                skipped_scope,
            } => write!(
                f,
                "ontology tool '{skipped_id}' ({skipped_scope}) resolved to '{resolved_name}', \
                 colliding with '{kept_id}' ({kept_scope}); skipped"
            ),
        }
    }
}

/// Fatal collision with a reserved built-in product MCP tool name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReservedNameCollision {
    pub resolved_name: String,
    pub id: String,
    pub scope: ToolScope,
}

/// Error returned when an ontology defines a tool whose resolved name collides
/// with a built-in product MCP tool name.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub struct ReservedToolNameError {
    pub collisions: Vec<ReservedNameCollision>,
}

impl fmt::Display for ReservedToolNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let details: Vec<String> = self
            .collisions
            .iter()
            .map(|c| format!("'{}' (tool '{}' at {})", c.resolved_name, c.id, c.scope))
            .collect();
        write!(
            f,
            "ontology tool name collides with reserved built-in MCP tool name: {}",
            details.join(", ")
        )
    }
}

/// Validate that no tool in `model` resolves to a reserved built-in product MCP
/// tool name.
pub fn validate_tool_names(model: &GraphModel) -> Result<(), ReservedToolNameError> {
    OntologyToolCatalog::from_model(model).check_reserved_names()
}

/// Deterministic resolved catalog of tools extracted from a [`GraphModel`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OntologyToolCatalog {
    tools: IndexMap<String, ResolvedTool>,
    warnings: Vec<CatalogWarning>,
    reserved_collisions: Vec<ReservedNameCollision>,
}

impl OntologyToolCatalog {
    /// Extract tools in deterministic order: model → nodes → relationships.
    pub fn from_model(model: &GraphModel) -> Self {
        let mut catalog = Self::default();
        for (tool_id, tool) in &model.extensions.tools {
            catalog.insert_tool(ToolScope::Model, tool_id, tool, &[]);
        }
        for (node_id, node) in &model.nodes {
            for (tool_id, tool) in &node.extensions.tools {
                catalog.insert_tool(
                    ToolScope::Node(node_id.clone()),
                    tool_id,
                    tool,
                    &node.aliases,
                );
            }
        }
        for (rel_id, rel) in &model.relationships {
            for (tool_id, tool) in &rel.extensions.tools {
                catalog.insert_tool(
                    ToolScope::Relationship(rel_id.clone()),
                    tool_id,
                    tool,
                    &rel.aliases,
                );
            }
        }
        catalog
    }

    fn insert_tool(
        &mut self,
        scope: ToolScope,
        tool_id: &str,
        tool: &Tool,
        entity_aliases: &[String],
    ) {
        let resolution = resolve_tool_name(&scope, tool_id);
        if is_reserved_product_mcp_tool_name(&resolution.resolved_name) {
            self.reserved_collisions.push(ReservedNameCollision {
                resolved_name: resolution.resolved_name,
                id: tool_id.to_owned(),
                scope,
            });
            return;
        }
        if let Some(adjustment) = resolution.adjustment {
            self.warnings.push(CatalogWarning::NameSanitized {
                resolved_name: resolution.resolved_name.clone(),
                raw_name: resolution.raw_name,
                scope: scope.clone(),
                adjustment,
            });
        }
        if let Some(kept) = self.tools.get(&resolution.resolved_name) {
            self.warnings.push(CatalogWarning::NameCollision {
                resolved_name: resolution.resolved_name,
                kept_id: kept.id.clone(),
                kept_scope: kept.scope.clone(),
                skipped_id: tool_id.to_owned(),
                skipped_scope: scope,
            });
            return;
        }
        let resolved_name = resolution.resolved_name;
        self.tools.insert(
            resolved_name.clone(),
            ResolvedTool {
                name: resolved_name,
                id: tool_id.to_owned(),
                scope,
                tool_type: tool.r#type,
                title: tool.name.clone(),
                description: tool.description.clone(),
                query: tool.query.clone(),
                parameters: tool.parameters.clone(),
                entity_aliases: entity_aliases.to_vec(),
            },
        );
    }

    pub fn tools(&self) -> impl ExactSizeIterator<Item = &ResolvedTool> {
        self.tools.values()
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tools.len()
    }

    pub fn get(&self, resolved_name: &str) -> Option<&ResolvedTool> {
        self.tools.get(resolved_name)
    }

    pub fn warnings(&self) -> &[CatalogWarning] {
        &self.warnings
    }

    pub fn reserved_collisions(&self) -> &[ReservedNameCollision] {
        &self.reserved_collisions
    }

    pub fn check_reserved_names(&self) -> Result<(), ReservedToolNameError> {
        if self.reserved_collisions.is_empty() {
            Ok(())
        } else {
            Err(ReservedToolNameError {
                collisions: self.reserved_collisions.clone(),
            })
        }
    }

    /// Lexical search across `name`, `title`, `description`, `scopeId`, entity
    /// `aliases`, and parameter names with optional scope, type, and limit
    /// filters.
    pub fn search(&self, query: &ToolSearchQuery<'_>) -> Vec<&ResolvedTool> {
        self.search_matching(query, |_| true)
    }

    /// Lexical search over tools accepted by `predicate`, applying
    /// `query.limit` after filtering so callers with an admission policy (such
    /// as read-only servers) keep bounded truncation in one place.
    pub fn search_matching(
        &self,
        query: &ToolSearchQuery<'_>,
        mut predicate: impl FnMut(&ResolvedTool) -> bool,
    ) -> Vec<&ResolvedTool> {
        search_tools(self.tools.values().filter(|tool| predicate(tool)), query)
    }
}

struct NameResolution {
    raw_name: String,
    resolved_name: String,
    adjustment: Option<NameAdjustment>,
}

fn resolve_tool_name(scope: &ToolScope, tool_id: &str) -> NameResolution {
    let raw_name = match scope {
        ToolScope::Model => tool_id.to_owned(),
        ToolScope::Node(entity_id) | ToolScope::Relationship(entity_id) => {
            format!("{entity_id}__{tool_id}")
        }
    };
    let mut sanitized = false;
    let mut cleaned = String::with_capacity(raw_name.len().min(MAX_TOOL_NAME_LEN));
    for ch in raw_name.chars() {
        if is_valid_tool_name_char(ch) {
            cleaned.push(ch);
        } else {
            cleaned.push('_');
            sanitized = true;
        }
    }
    if cleaned.is_empty() {
        cleaned.push('_');
        sanitized = true;
    }
    debug_assert!(cleaned.is_ascii());
    let truncated = cleaned.len() > MAX_TOOL_NAME_LEN;
    if truncated {
        cleaned.truncate(MAX_TOOL_NAME_LEN);
    }
    let adjustment = match (sanitized, truncated) {
        (true, true) => Some(NameAdjustment::SanitizedAndTruncated),
        (true, false) => Some(NameAdjustment::Sanitized),
        (false, true) => Some(NameAdjustment::Truncated),
        (false, false) => None,
    };
    NameResolution {
        raw_name,
        resolved_name: cleaned,
        adjustment,
    }
}
