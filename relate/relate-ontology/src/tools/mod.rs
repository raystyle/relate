//! Shared Ontology Graph Spec 2.0.0 tool catalog: deterministic extraction,
//! MCP-safe naming/sanitization/truncation, collision handling, JSON Schema
//! projection, strict argument validation, and lexical search.

mod bind;
mod catalog;
mod search;
#[cfg(test)]
mod tests;
mod types;

pub use bind::ToolArgError;
pub use catalog::{
    is_valid_tool_name_char, validate_tool_names, CatalogWarning, NameAdjustment,
    OntologyToolCatalog, ReservedNameCollision, ReservedToolNameError, MAX_TOOL_NAME_LEN,
};
pub use search::ToolSearchQuery;
pub use types::{
    parse_tool_type, ParseToolScopeError, ParseToolTypeError, ResolvedTool, ToolScope,
    ToolScopeKind,
};
