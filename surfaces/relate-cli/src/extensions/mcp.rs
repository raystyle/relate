//! The extension mount's MCP stdio server (ADR-0442, ADR-0447): the host
//! side of the wire whose shared facts live in [`relate_wire::mcp`] and
//! whose tool bodies live in [`relate_mcp::tools`].

use std::io::{BufRead, Write};
use std::time::Duration;

use relate::{Connection, Database};
use relate_mcp::tools::{self as tool_layer, Limits, ToolOutcome};
use relate_wire::mcp::{self, Capacity, CommitFacts, Response, StreamBudget};
use relate_wire::read_cap::{write_line, DeadlineReader, LineArrival};
use serde_json::Value;

use crate::extensions::host::{HostError, RunSummary};
use crate::extensions::manifest::CommandManifest;
use crate::extensions::protocol::{self, Caps};
use crate::extensions::write::CommitFraming;

pub(crate) mod handshake;
pub(crate) mod process;
mod refusal;
mod tools_impl;

use refusal::ToolFailure;
pub(crate) use refusal::{McpError, McpRefusal};

/// One decoded request classified by the mount's method vocabulary.
#[derive(Debug)]
pub(crate) enum Route {
    Notification,
    Initialize { id: Value, params: Option<Value> },
    ToolsList { id: Value },
    ToolsCall { id: Value, params: Option<Value> },
    Unknown { id: Value, method: String },
}

impl Route {
    pub(crate) fn of(request: mcp::Request) -> Result<Self, McpError> {
        let Some(id) = request.id else {
            return if mcp::is_notification(&request.method) {
                Ok(Self::Notification)
            } else {
                Err(McpError::RequestWithoutId {
                    method: request.method,
                })
            };
        };
        Ok(match request.method.as_str() {
            mcp::METHOD_INITIALIZE => Self::Initialize {
                id,
                params: request.params,
            },
            mcp::METHOD_TOOLS_LIST => Self::ToolsList { id },
            mcp::METHOD_TOOLS_CALL => Self::ToolsCall {
                id,
                params: request.params,
            },
            _ => Self::Unknown {
                id,
                method: request.method,
            },
        })
    }

    fn method(&self) -> &str {
        match self {
            Self::Notification => "notifications/*",
            Self::Initialize { .. } => mcp::METHOD_INITIALIZE,
            Self::ToolsList { .. } => mcp::METHOD_TOOLS_LIST,
            Self::ToolsCall { .. } => mcp::METHOD_TOOLS_CALL,
            Self::Unknown { method, .. } => method,
        }
    }
}

/// Active phase after the first line has established the session; narrows
/// `handle_line` so neither `AwaitingFirstLine` nor `Closed` is representable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EstablishedPhase {
    AwaitingInitialize,
    Running,
}

/// Explicit MCP session lifecycle phase.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SessionPhase<O> {
    /// Before the first request line arrives: reads are bounded by `deadline`;
    /// the first line moves to `AwaitingInitialize` via [`Self::establish`].
    AwaitingFirstLine { out: O, deadline: Duration },
    /// Established (reads unbounded), waiting for a valid `initialize` request;
    /// valid `initialize` moves to `Running` via [`Self::mark_initialized`].
    AwaitingInitialize { out: O },
    /// Handshake complete: serves `tools/list` and `tools/call` until EOF or
    /// fatal error moves to `Closed` via [`Self::close`].
    Running { out: O },
    /// Terminal state: owns no response sink and refuses all writes.
    Closed,
}

impl<O> SessionPhase<O> {
    fn new(out: O, deadline: Duration) -> Self {
        Self::AwaitingFirstLine { out, deadline }
    }

    fn into_sink(self) -> Option<O> {
        match self {
            Self::AwaitingFirstLine { out, .. }
            | Self::AwaitingInitialize { out }
            | Self::Running { out } => Some(out),
            Self::Closed => None,
        }
    }

    fn sink_mut(&mut self) -> Option<&mut O> {
        match self {
            Self::AwaitingFirstLine { out, .. }
            | Self::AwaitingInitialize { out }
            | Self::Running { out } => Some(out),
            Self::Closed => None,
        }
    }

    fn close(&mut self) -> Option<O> {
        std::mem::replace(self, Self::Closed).into_sink()
    }

    fn establish(&mut self) {
        let Self::AwaitingFirstLine { out, .. } = std::mem::replace(self, Self::Closed) else {
            unreachable!("establish is only called from AwaitingFirstLine");
        };
        *self = Self::AwaitingInitialize { out };
    }

    fn ensure_established(&mut self) -> Result<EstablishedPhase, McpError> {
        match self {
            Self::AwaitingFirstLine { .. } => {
                self.establish();
                Ok(EstablishedPhase::AwaitingInitialize)
            }
            Self::AwaitingInitialize { .. } => Ok(EstablishedPhase::AwaitingInitialize),
            Self::Running { .. } => Ok(EstablishedPhase::Running),
            Self::Closed => Err(McpError::SessionClosed),
        }
    }

    fn mark_initialized(&mut self) {
        let Self::AwaitingInitialize { out } = std::mem::replace(self, Self::Closed) else {
            unreachable!("mark_initialized is only called from AwaitingInitialize");
        };
        *self = Self::Running { out };
    }

    fn next_arrival(&self, input: &DeadlineReader) -> Result<Option<LineArrival>, McpError> {
        match self {
            Self::AwaitingFirstLine { deadline, .. } => {
                input
                    .next(*deadline)
                    .map(Some)
                    .ok_or(McpError::ReadDeadline {
                        deadline: *deadline,
                    })
            }
            Self::AwaitingInitialize { .. } | Self::Running { .. } => {
                Ok(Some(input.next_blocked()))
            }
            Self::Closed => Ok(None),
        }
    }

    fn eof_verdict(&self) -> Result<(), McpError> {
        match self {
            Self::Running { .. } => Ok(()),
            Self::AwaitingFirstLine { .. } | Self::AwaitingInitialize { .. } => {
                Err(McpError::InitializeMissing)
            }
            Self::Closed => Err(McpError::SessionClosed),
        }
    }

    #[cfg(test)]
    fn is_closed(&self) -> bool {
        matches!(self, Self::Closed)
    }

    #[cfg(test)]
    fn is_established(&self) -> bool {
        matches!(self, Self::AwaitingInitialize { .. } | Self::Running { .. })
    }

    #[cfg(test)]
    fn is_initialized(&self) -> bool {
        matches!(self, Self::Running { .. })
    }
}

impl<O: Write> SessionPhase<O> {
    fn respond(&mut self, line: &str) -> Result<(), McpError> {
        let Some(out) = self.sink_mut() else {
            return Err(McpError::SessionClosed);
        };
        write_line(out, line).map_err(|e| McpError::ResponseWriteFailed(e.to_string()))
    }
}

/// One live MCP session: the child's request stream, the lifecycle phase
/// (owning the response sink and handshake deadline), the caps, and the
/// manifest facts the `initialize` result publishes.
pub(crate) struct Session<O: Write> {
    input: DeadlineReader,
    phase: SessionPhase<O>,
    caps: Caps,
    fresh_store_required: bool,
    commit: CommitFacts,
    budget: StreamBudget,
    summary: Option<RunSummary>,
}

impl<O: Write> Session<O> {
    pub(crate) fn new<R: BufRead + Send + 'static>(
        input: R,
        out: O,
        caps: Caps,
        command: &CommandManifest,
    ) -> Self {
        Self {
            input: DeadlineReader::spawn(input, caps.mcp_request_bytes()),
            phase: SessionPhase::new(out, protocol::READ_DEADLINE),
            caps,
            fresh_store_required: command.requires_fresh_store,
            commit: command.commit,
            budget: StreamBudget::under(command.commit, caps.stream_bytes),
            summary: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_read_deadline(mut self, new_deadline: Duration) -> Self {
        if let SessionPhase::AwaitingFirstLine { deadline, .. } = &mut self.phase {
            *deadline = new_deadline;
        }
        self
    }

    fn limits(&self) -> Limits {
        Limits {
            max_statement_bytes: self.caps.statement_bytes,
            max_rows: self.caps.rows_per_statement,
            max_statements: self.caps.statements,
        }
    }

    /// Drive the session inside the manifest's commit framing, passing the
    /// closed response sink to `on_complete` inside the frame on clean EOF.
    fn drive_with_complete(
        self,
        store: &Database,
        conn: &mut Connection,
        on_complete: impl FnOnce(O) -> Result<(), HostError>,
    ) -> Result<Option<RunSummary>, HostError> {
        let (result, remaining) = self.drive_framed(store, conn, on_complete);
        drop(remaining);
        result
    }

    #[cfg(test)]
    pub(crate) fn drive_capturing(
        self,
        store: &Database,
        conn: &mut Connection,
    ) -> (Result<Option<RunSummary>, HostError>, O) {
        let mut captured = None;
        let (result, remaining) = self.drive_framed(store, conn, |out| {
            captured = Some(out);
            Ok(())
        });
        let out = captured
            .or(remaining)
            .expect("a scripted session starts active before drive_capturing");
        (result, out)
    }

    fn drive_framed(
        mut self,
        store: &Database,
        conn: &mut Connection,
        on_complete: impl FnOnce(O) -> Result<(), HostError>,
    ) -> (Result<Option<RunSummary>, HostError>, Option<O>) {
        let mut on_complete = Some(on_complete);
        let framed: Result<(), HostError> = self.commit.frame_import(conn, |conn| {
            self.run_loop(store, conn)?;
            let out = self
                .phase
                .close()
                .expect("a running session owns its sink at clean EOF");
            if let Some(finish) = on_complete.take() {
                finish(out)?;
            }
            Ok(())
        });
        let remaining = self.phase.close();
        (framed.map(|()| self.summary.take()), remaining)
    }

    fn run_loop(&mut self, store: &Database, conn: &mut Connection) -> Result<(), HostError> {
        while let Some(arrival) = self.phase.next_arrival(&self.input)? {
            match arrival {
                LineArrival::Eof => return self.phase.eof_verdict().map_err(HostError::from),
                LineArrival::Exceeded => {
                    return Err(McpError::RecordTooLarge {
                        limit: self.caps.mcp_request_bytes(),
                    }
                    .into());
                }
                LineArrival::Failed(detail) => {
                    return Err(McpError::ReadFailed(detail).into());
                }
                LineArrival::Line(line) => {
                    let active = self.phase.ensure_established()?;
                    self.charge_stream(&line)?;
                    self.handle_line(store, conn, active, &line)?;
                }
            }
        }
        Ok(())
    }

    fn charge_stream(&mut self, line: &[u8]) -> Result<(), HostError> {
        self.budget.charge_read_line(line).map_err(McpError::from)?;
        Ok(())
    }

    fn handle_line(
        &mut self,
        store: &Database,
        conn: &mut Connection,
        active: EstablishedPhase,
        line: &[u8],
    ) -> Result<(), HostError> {
        let request = match mcp::decode_request(line) {
            Ok(request) => request,
            Err(error) => {
                let refusal = McpRefusal::from(error);
                return self.respond(&refusal.into_line(Value::Null));
            }
        };
        let route = Route::of(request)?;
        let response_line = match (active, route) {
            (_, Route::Notification) => return Ok(()),
            (EstablishedPhase::AwaitingInitialize, Route::Initialize { id, params }) => {
                self.initialize_line(store, id, params.as_ref())?
            }
            (EstablishedPhase::AwaitingInitialize, other) => {
                return Err(McpError::InitializeNotFirst {
                    method: other.method().to_string(),
                }
                .into());
            }
            (EstablishedPhase::Running, Route::Initialize { id, .. }) => {
                McpRefusal::AlreadyInitialized.into_line(id)
            }
            (EstablishedPhase::Running, Route::ToolsList { id }) => {
                Response::success(id, mcp::extension_tools_list()).to_line()
            }
            (EstablishedPhase::Running, Route::ToolsCall { id, params }) => {
                self.call_tool(store, conn, id, params)?
            }
            (EstablishedPhase::Running, Route::Unknown { id, method }) => {
                McpRefusal::UnknownMethod { method }.into_line(id)
            }
        };
        self.respond(&response_line)
    }

    fn initialize_line(
        &mut self,
        store: &Database,
        id: Value,
        params: Option<&Value>,
    ) -> Result<String, HostError> {
        if let Err(refusal) = handshake::require_protocol_version(params) {
            return Ok(refusal.into_line(id));
        }
        let facts = self.initialize_result(store)?;
        self.phase.mark_initialized();
        Ok(Response::success(id, facts).to_line())
    }

    fn initialize_result(&self, store: &Database) -> Result<Value, HostError> {
        Ok(handshake::initialize_facts(
            self.caps,
            self.fresh_store_required,
            self.commit,
            store_capacity(store)?,
        ))
    }

    fn call_tool(
        &mut self,
        store: &Database,
        conn: &mut Connection,
        id: Value,
        params: Option<Value>,
    ) -> Result<String, HostError> {
        let outcome = match self.dispatch_tool(store, conn, params) {
            Ok(result) => self.tool_response(&id, &result),
            Err(ToolFailure::Refusal(refusal)) => Err(refusal),
            Err(ToolFailure::Fatal(error)) => return Err(error.into()),
        };
        Ok(outcome.unwrap_or_else(|refusal| refusal.into_line(id)))
    }

    fn tool_response(&self, id: &Value, result: &Value) -> Result<String, McpRefusal> {
        let text = result.to_string();
        let line = Response::success(id.clone(), mcp::tool_result(&text, false)).to_line();
        let limit = self.caps.mcp_response_bytes();
        if line.len() as u64 > limit {
            return Err(McpRefusal::ResultTooLarge { limit });
        }
        Ok(line)
    }

    fn dispatch_tool(
        &mut self,
        store: &Database,
        conn: &mut Connection,
        params: Option<Value>,
    ) -> Result<Value, ToolFailure> {
        let (name, arguments) = tool_layer::call_parts(params.as_ref())?;
        if name == mcp::REPORT_OUTPUT {
            return self.report_output(arguments);
        }
        let outcome = self.run_tool(name, arguments, conn)?;
        self.render_tool(name, store, outcome)
    }

    fn run_tool(
        &mut self,
        name: &str,
        arguments: &serde_json::Map<String, Value>,
        conn: &mut Connection,
    ) -> Result<ToolOutcome, ToolFailure> {
        let limits = self.limits();
        let call =
            |conn: &mut Connection| tool_layer::Tools::new(conn, limits).call(name, arguments);
        if !tool_layer::writes(name) {
            return Ok(call(conn)?);
        }
        match self.commit.write_batch(conn, call) {
            Ok(outcome) => Ok(outcome),
            Err(error) => Err(match self.commit {
                CommitFacts::PerBatch => ToolFailure::Refusal(McpRefusal::from(error)),
                CommitFacts::WholeImport => ToolFailure::Fatal(McpError::WholeImportBatchFailed {
                    detail: error.to_string(),
                }),
            }),
        }
    }

    fn respond(&mut self, line: &str) -> Result<(), HostError> {
        self.phase.respond(line).map_err(HostError::from)
    }
}

fn store_capacity(store: &Database) -> Result<Capacity, HostError> {
    let (used, limit) = store.memory_usage().map_err(HostError::from)?;
    Ok(Capacity::new(used, limit))
}

#[cfg(test)]
mod tests;
