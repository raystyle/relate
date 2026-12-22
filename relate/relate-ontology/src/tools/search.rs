//! In-memory lexical search over resolved ontology tools.

use ontology_graph_spec::model::types::ToolType;

use super::types::{ResolvedTool, ToolScopeKind};

const WEIGHT_EXACT_NAME: u32 = 20;
const WEIGHT_NAME_SUBSTR: u32 = 10;
const WEIGHT_TITLE: u32 = 8;
const WEIGHT_SCOPE_ID: u32 = 8;
const WEIGHT_ALIAS: u32 = 6;
const WEIGHT_PARAM_NAME: u32 = 5;
const WEIGHT_DESCRIPTION: u32 = 3;

/// Query filters and search text for [`super::OntologyToolCatalog::search`].
/// An empty `query` applies no text filter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolSearchQuery<'a> {
    pub query: &'a str,
    pub scope: Option<ToolScopeKind>,
    pub tool_type: Option<ToolType>,
    pub limit: Option<usize>,
}

pub(super) fn search_tools<'a>(
    tools: impl Iterator<Item = &'a ResolvedTool>,
    query: &ToolSearchQuery<'_>,
) -> Vec<&'a ResolvedTool> {
    let tokens = tokenize_search(query.query);
    let filtered = tools.filter(|tool| matches_filters(tool, query));
    let mut found: Vec<&'a ResolvedTool> = if tokens.is_empty() {
        filtered.collect()
    } else {
        let mut scored: Vec<(u32, usize, &'a ResolvedTool)> = filtered
            .enumerate()
            .filter_map(|(idx, tool)| Some((lexical_score(tool, &tokens)?, idx, tool)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, tool)| tool).collect()
    };
    if let Some(limit) = query.limit {
        found.truncate(limit);
    }
    found
}

fn matches_filters(tool: &ResolvedTool, query: &ToolSearchQuery<'_>) -> bool {
    if let Some(scope) = query.scope {
        if tool.scope.kind() != scope {
            return false;
        }
    }
    if let Some(tool_type) = query.tool_type {
        if tool.tool_type != tool_type {
            return false;
        }
    }
    true
}

fn tokenize_search(raw: &str) -> Vec<String> {
    raw.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|tok| !tok.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn lexical_score(tool: &ResolvedTool, tokens: &[String]) -> Option<u32> {
    let name = tool.name.to_lowercase();
    let title = tool.title.to_lowercase();
    let description = tool.description.to_lowercase();
    let scope_id = tool.scope.entity_id().map(str::to_lowercase);
    let aliases: Vec<String> = tool
        .entity_aliases
        .iter()
        .map(|a| a.to_lowercase())
        .collect();
    let param_names: Vec<String> = tool.parameters.keys().map(|k| k.to_lowercase()).collect();

    let mut total = 0u32;
    for token in tokens {
        let mut token_score = 0u32;
        if name == *token {
            token_score += WEIGHT_EXACT_NAME;
        } else if name.contains(token) {
            token_score += WEIGHT_NAME_SUBSTR;
        }
        if title.contains(token) {
            token_score += WEIGHT_TITLE;
        }
        if scope_id.as_deref().is_some_and(|s| s.contains(token)) {
            token_score += WEIGHT_SCOPE_ID;
        }
        if aliases.iter().any(|a| a.contains(token)) {
            token_score += WEIGHT_ALIAS;
        }
        if param_names.iter().any(|p| p.contains(token)) {
            token_score += WEIGHT_PARAM_NAME;
        }
        if description.contains(token) {
            token_score += WEIGHT_DESCRIPTION;
        }
        if token_score == 0 {
            return None;
        }
        total += token_score;
    }
    Some(total)
}
