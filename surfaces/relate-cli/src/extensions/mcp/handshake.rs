//! Shared MCP initialize-handshake helpers (ADR-0442 §4, ADR-0447):
//! used by both the host session (`extensions::mcp`) and the hostless
//! `extension check` diagnostic (`extensions::check::mcp`).

use relate_mcp::tools::ToolError;
use relate_wire::mcp::{
    self, Capacity, CommitFacts, ServerCapabilities, ServerFacts, ServerInfo, MCP_PROTOCOL_VERSION,
};
use serde_json::Value;

use super::McpRefusal;
use crate::extensions::protocol::Caps;

/// Render the `initialize` result payload as [`ServerFacts`].
pub(crate) fn initialize_facts(
    caps: Caps,
    fresh_store_required: bool,
    commit: CommitFacts,
    capacity: Capacity,
) -> Value {
    serde_json::to_value(ServerFacts {
        server_info: server_info(),
        protocol_version: MCP_PROTOCOL_VERSION.to_string(),
        capabilities: ServerCapabilities::tools_only(),
        fresh_store_required,
        commit_policy: commit,
        caps: caps.mcp_facts(),
        capacity,
    })
    .expect("the initialize facts serialize")
}

/// Host server identity published in `initialize` responses.
pub(crate) fn server_info() -> ServerInfo {
    ServerInfo {
        name: "relate".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// Validate that `initialize` params carry a string `protocolVersion` member.
pub(crate) fn require_protocol_version(params: Option<&Value>) -> Result<&str, McpRefusal> {
    let member = mcp::object_member("params", params)
        .map_err(|detail| McpRefusal::from(ToolError::InvalidParams { detail }))?
        .and_then(|params| params.get("protocolVersion"));
    match member {
        Some(Value::String(version)) => Ok(version),
        _ => Err(McpRefusal::from(ToolError::InvalidParams {
            detail: "initialize requires a string \"protocolVersion\"".to_string(),
        })),
    }
}
