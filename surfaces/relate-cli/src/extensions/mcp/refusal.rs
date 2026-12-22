//! Refusal and fatal-error vocabulary for the extension mount's MCP stdio
//! session (ADR-0442, ADR-0447).

use std::time::Duration;

use relate_mcp::tools::ToolError;
use relate_wire::mcp::{
    RequestError, Response, StreamCapExceeded, INVALID_PARAMS, METHOD_NOT_FOUND, STREAM_CAP_REMEDY,
};
use serde_json::Value;

/// Per-call JSON-RPC refusals answered to the child while the session continues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum McpRefusal {
    /// Strict JSON-RPC request decode error (`RequestError::Display`).
    Request(RequestError),
    /// Unrecognized method (`unknown method '<method>'`).
    UnknownMethod { method: String },
    /// Second `initialize` after handshake (`initialize was already answered`).
    AlreadyInitialized,
    /// Tool response exceeds response record cap (`the tools/call result would exceed ...`).
    ResultTooLarge { limit: u64 },
    /// Shared tool-layer refusal (`ToolError::Display`).
    Tool(ToolError),
}

impl From<ToolError> for McpRefusal {
    fn from(error: ToolError) -> Self {
        Self::Tool(error)
    }
}

impl From<RequestError> for McpRefusal {
    fn from(error: RequestError) -> Self {
        Self::Request(error)
    }
}

impl McpRefusal {
    pub(crate) fn code(&self) -> i64 {
        match self {
            Self::Request(error) => error.code(),
            Self::UnknownMethod { .. } => METHOD_NOT_FOUND,
            Self::AlreadyInitialized => INVALID_PARAMS,
            Self::ResultTooLarge { .. } => INVALID_PARAMS,
            Self::Tool(error) => error.code(),
        }
    }

    pub(crate) fn into_line(self, id: Value) -> String {
        Response::error(id, self.code(), self.to_string()).to_line()
    }
}

impl std::fmt::Display for McpRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request(error) => write!(f, "{error}"),
            Self::UnknownMethod { method } => write!(f, "unknown method '{method}'"),
            Self::AlreadyInitialized => write!(f, "initialize was already answered"),
            Self::ResultTooLarge { limit } => write!(
                f,
                "the tools/call result would exceed the {limit}-byte response cap"
            ),
            Self::Tool(error) => write!(f, "{error}"),
        }
    }
}

/// Fatal failures of the MCP session (exit 1 through `HostError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum McpError {
    /// EOF before handshake completed (`the extension child ended its MCP session without an initialize request`).
    InitializeMissing,
    /// Non-initialize request before handshake (`the first MCP request must be initialize, got '<method>'`).
    InitializeNotFirst { method: String },
    /// Non-notification message missing `id` (`the MCP request '<method>' carries no id; ...`).
    RequestWithoutId { method: String },
    /// `batch_cypher` failed inside a `whole-import` transaction (`the extension MCP batch failed ...`).
    WholeImportBatchFailed { detail: String },
    /// Unrenderable tool outcome (`the MCP tool '<tool>' answered a result shape this mount cannot render`).
    UnexpectedOutcome { tool: String },
    /// Request line exceeded framing cap (`the extension MCP request exceeds the <limit>-byte record cap`).
    RecordTooLarge { limit: u64 },
    /// Stream exceeded `whole-import` byte cap (`the extension MCP request stream exceeds ...`).
    StreamTooLarge { limit: u64 },
    /// Request stream I/O failure (`failed to read the extension MCP request stream: <detail>`).
    ReadFailed(String),
    /// First request did not arrive within handshake deadline (`the extension wrote no MCP request within ...`).
    ReadDeadline { deadline: Duration },
    /// Attempted write after session transitioned to `Closed` (`the extension MCP session is closed`).
    SessionClosed,
    /// Response pipe write failure (`failed to send an MCP response to the extension: <detail>`).
    ResponseWriteFailed(String),
}

impl From<StreamCapExceeded> for McpError {
    fn from(refused: StreamCapExceeded) -> Self {
        Self::StreamTooLarge {
            limit: refused.limit,
        }
    }
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InitializeMissing => f.write_str(
                "the extension child ended its MCP session without an initialize request",
            ),
            Self::InitializeNotFirst { method } => write!(
                f,
                "the first MCP request must be initialize, got '{method}'"
            ),
            Self::RequestWithoutId { method } => write!(
                f,
                "the MCP request '{method}' carries no id; only notifications may omit it"
            ),
            Self::WholeImportBatchFailed { detail } => write!(
                f,
                "the extension MCP batch failed inside the whole-import transaction: {detail}"
            ),
            Self::UnexpectedOutcome { tool } => write!(
                f,
                "the MCP tool '{tool}' answered a result shape this mount cannot render"
            ),
            Self::RecordTooLarge { limit } => write!(
                f,
                "the extension MCP request exceeds the {limit}-byte record cap"
            ),
            Self::StreamTooLarge { limit } => write!(
                f,
                "the extension MCP request stream exceeds the {limit}-byte whole-import \
                 stream cap; {STREAM_CAP_REMEDY}"
            ),
            Self::ReadFailed(detail) => {
                write!(
                    f,
                    "failed to read the extension MCP request stream: {detail}"
                )
            }
            Self::ReadDeadline { deadline } => {
                write!(f, "the extension wrote no MCP request within {deadline:?}")
            }
            Self::SessionClosed => f.write_str("the extension MCP session is closed"),
            Self::ResponseWriteFailed(detail) => {
                write!(
                    f,
                    "failed to send an MCP response to the extension: {detail}"
                )
            }
        }
    }
}

/// Failure classes from `tools/call`: a per-call refusal keeps the session
/// alive, while a fatal error ends the run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ToolFailure {
    Refusal(McpRefusal),
    Fatal(McpError),
}

impl From<McpRefusal> for ToolFailure {
    fn from(refusal: McpRefusal) -> Self {
        Self::Refusal(refusal)
    }
}

impl From<ToolError> for ToolFailure {
    fn from(error: ToolError) -> Self {
        Self::Refusal(McpRefusal::from(error))
    }
}

impl From<McpError> for ToolFailure {
    fn from(error: McpError) -> Self {
        Self::Fatal(error)
    }
}
