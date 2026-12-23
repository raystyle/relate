//! 三面适配器(二): MCP stdio 薄子进程 —— 本地 agent 的接入形态。
//!
//! Claude Code 的 `.mcp.json` 直接 spawn 这个入口(`relate-daemon mcp
//! --database PATH`)。双形态:
//!
//! - **转发形态**(daemon 在场):MCP 会话由上游 `McpServer` 应答——但
//!   它持的是 `:memory:` 占位库,握手、`tools/list`、参数校验、错误
//!   词汇全部上游;每个 `tools/call` 在 relay 层截获,转成 daemon 的
//!   `execute`/`get_schema` JSON-RPC。这是唯一保持 "唯一可写进程"
//!   纪律的形态。
//! - **本地形态**(daemon 不在):薄进程自己开库(写名请求持租约到
//!   stdin EOF),与 CLI 探测路由同一语义。
//!
//! 转发失败 **显式报错给 MCP 客户端让它重连**,绝不静默降级本地开库:
//! daemon 刚死时它的租约可能仍在文件上,静默降级会造出第二写者竞态。
//! 这与 CLI 路由不同——CLI 是人看的可以再试,MCP 是 agent 长连接,
//! 一个明确的工具错误(agent 能读能重试)比一个看不见的写者分裂安全。

use crate::daemon;
use crate::error::RelateError;
use crate::manager::StoreManager;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// The MCP stdio entry: one store, one MCP session, stdin-to-EOF.
/// With a live daemon every tool call rides the IPC protocol; without
/// one the calls run against a store opened in this process. The choice
/// is made once per session (the daemon dying mid-session surfaces as a
/// typed error on the affected calls, never as a silent local fallback).
pub fn serve(runtime: &Path, database: &str) -> Result<(), RelateError> {
    match daemon::probe(runtime) {
        Ok(()) => relay_session(runtime, database),
        Err(_) => local_session(database),
    }
}

/// The forwarding shape: the upstream `McpServer` answers the protocol
/// (handshake, tool list, parameter vocabulary) over an in-memory
/// placeholder store, and every `tools/call` is intercepted here and
/// routed to the daemon's `execute`/`get_schema`.
fn relay_session(runtime: &Path, database: &str) -> Result<(), RelateError> {
    let placeholder =
        relate::Database::open(":memory:").map_err(|error| RelateError::new(error.to_string()))?;
    let config = relate_mcp::McpServerConfig {
        transport: relate_mcp::Transport::Stdio,
        ..relate_mcp::McpServerConfig::default()
    };
    let server = relate_mcp::McpServer::new_shared(std::sync::Arc::new(placeholder), config)
        .map_err(|error| RelateError::new(error.to_string()))?;
    let runtime = runtime.to_path_buf();
    let database = database.to_string();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    relay_loop(&server, &runtime, &database, stdin.lock(), stdout.lock())
}

fn relay_loop(
    server: &relate_mcp::McpServer,
    runtime: &std::path::Path,
    database: &str,
    reader: impl BufRead,
    mut writer: impl Write,
) -> Result<(), RelateError> {
    for line in reader.lines() {
        let line = line.map_err(|error| RelateError::new(error.to_string()))?;
        if line.trim().is_empty() {
            continue;
        }
        // Intercept tool calls and the tools/list advertisement: the db
        // family is this fork's addition, so the upstream three-tool list
        // is extended with its specs. Every other method (initialize,
        // ping, notifications) is answered by the upstream protocol
        // machine over the placeholder.
        let response = match tool_call_parts(&line) {
            Some((id, name, arguments)) => relay_tool_call(runtime, database, id, name, arguments),
            None => tools_list_response(server, &line),
        };
        if let Some(response) = response {
            writeln!(writer, "{response}").map_err(|e| RelateError::new(e.to_string()))?;
            writer
                .flush()
                .map_err(|e| RelateError::new(e.to_string()))?;
        }
    }
    Ok(())
}

/// The db family's tool specs, advertised beside the upstream three —
/// the one table the `tools/call` interception serves, so the
/// advertisement and the dispatch cannot drift apart.
const DB_TOOLS: &[(&str, &str, &str)] = &[
    (
        "db_list",
        "List every store in the registry: database path, mode, read/write counts, and the network face ports that are up.",
        "{\"type\":\"object\",\"properties\":{},\"required\":[]}",
    ),
    (
        "db_open",
        "Attach a store to the registry (creating it when `create` is true, the default). Optionally start its network faces (`bolt`, `http`, `mcp`).",
        "{\"type\":\"object\",\"properties\":{\"database\":{\"type\":\"string\",\"description\":\"The store path.\"},\"create\":{\"type\":\"boolean\",\"default\":true},\"bolt\":{\"type\":\"boolean\"},\"http\":{\"type\":\"boolean\"},\"mcp\":{\"type\":\"boolean\"}},\"required\":[\"database\"]}",
    ),
    (
        "db_close",
        "Detach a store from the registry; its leases and network faces stop with it.",
        "{\"type\":\"object\",\"properties\":{\"database\":{\"type\":\"string\",\"description\":\"The store path.\"}},\"required\":[\"database\"]}",
    ),
];

/// `tools/list` answered by the upstream machine, extended with the db
/// family; every other method passes through unchanged.
fn tools_list_response(server: &relate_mcp::McpServer, line: &str) -> Option<String> {
    let upstream = server.handle_message(line)?;
    let body: Value = serde_json::from_str(line).ok()?;
    if body.get("method").and_then(Value::as_str) != Some("tools/list") {
        return Some(upstream);
    }
    let mut response: Value = serde_json::from_str(&upstream).ok()?;
    let tools = response
        .get_mut("result")
        .and_then(|result| result.get_mut("tools"))
        .and_then(Value::as_array_mut)?;
    for (name, description, schema) in DB_TOOLS {
        tools.push(json!({
            "name": name,
            "description": description,
            "inputSchema": serde_json::from_str::<Value>(schema)
                .expect("the db tool schemas are valid JSON"),
        }));
    }
    Some(response.to_string())
}

/// `Some((id, name, arguments))` when the line is a `tools/call` request
/// (a request, not a notification: no id means no response and no
/// interception — the upstream machine's notification rule).
fn tool_call_parts(line: &str) -> Option<(Value, String, Value)> {
    let body: Value = serde_json::from_str(line).ok()?;
    if body.get("method").and_then(Value::as_str) != Some("tools/call") {
        return None;
    }
    let id = body.get("id")?.clone();
    let params = body.get("params")?;
    let name = params.get("name")?.as_str()?.to_string();
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Some((id, name, arguments))
}

/// One intercepted tool call, forwarded to the daemon. Errors are typed
/// tool errors the agent can read and retry — never a silent local
/// fallback (the daemon's lease may still be on the file).
fn relay_tool_call(
    runtime: &Path,
    database: &str,
    id: Value,
    name: String,
    arguments: Value,
) -> Option<String> {
    let outcome: Result<Value, String> = match name.as_str() {
        "read_cypher" | "write_cypher" => {
            let statement = arguments
                .get("statement")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let read_only = name == "read_cypher";
            // The daemon's execute returns the canonical per-statement
            // envelope stream; the tool's text payload is the LAST
            // statement's envelope (the tool contract is one statement,
            // and the upstream tool renders exactly one envelope).
            daemon::request(
                runtime,
                "execute",
                json!({
                    "database": database,
                    "cypher": statement,
                    "read_only": read_only,
                }),
            )
            .and_then(|result| {
                let envelopes = result
                    .get("envelopes")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                envelopes
                    .last()
                    .cloned()
                    .ok_or_else(|| RelateError::new("the daemon returned no envelope"))
            })
            .map_err(|error| error.message().to_string())
        }
        "get_schema" => daemon::request(runtime, "get_schema", json!({"database": database}))
            .map_err(|error| error.message().to_string()),
        // The db-management family: the agent manages the registry
        // without leaving the session. The daemon's control-plane
        // methods are already there — the relay just maps the tool
        // vocabulary onto them.
        "db_list" => daemon::request(runtime, "list_stores", json!({}))
            .map_err(|error| error.message().to_string()),
        "db_open" => {
            let target = arguments
                .get("database")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let create = arguments
                .get("create")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            daemon::request(
                runtime,
                "open",
                json!({"database": target, "create": create}),
            )
            .map_err(|error| error.message().to_string())
        }
        "db_close" => {
            let target = arguments
                .get("database")
                .and_then(Value::as_str)
                .unwrap_or_default();
            daemon::request(runtime, "close", json!({"database": target}))
                .map_err(|error| error.message().to_string())
        }
        other => Err(format!(
            "unknown tool {other}; the daemon relay serves read_cypher, write_cypher, get_schema, db_list, db_open and db_close"
        )),
    };
    Some(match outcome {
        Ok(result) => success_line(id, &result),
        Err(message) => error_line(id, &message),
    })
}

fn success_line(id: Value, result: &Value) -> String {
    let response = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{"type": "text", "text": result.to_string()}],
            "isError": false,
        },
    });
    response.to_string()
}

fn error_line(id: Value, message: &str) -> String {
    let response = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{"type": "text", "text": message}],
            "isError": true,
        },
    });
    response.to_string()
}

/// The local shape: no daemon, so this process holds the lease until
/// stdin EOF. A `.rl` bundle beside a foreign writer reports busy — the
/// same typed vocabulary the CLI surfaces.
fn local_session(database: &str) -> Result<(), RelateError> {
    let manager = StoreManager::new();
    manager.open(database, true, crate::manager::StoreConfig::default())?;
    let db = manager
        .database_handle(database)
        .ok_or_else(|| RelateError::new("the store could not be opened locally"))?;
    let config = relate_mcp::McpServerConfig {
        transport: relate_mcp::Transport::Stdio,
        ..relate_mcp::McpServerConfig::default()
    };
    let server = relate_mcp::McpServer::new_shared(db, config)
        .map_err(|error| RelateError::new(error.to_string()))?;
    let manager = std::sync::Arc::new(manager);
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|error| RelateError::new(error.to_string()))?;
        if line.trim().is_empty() {
            continue;
        }
        // The db-management family acts on this process's registry and is
        // advertised beside the upstream tools; the upstream tools run on
        // the real store; everything else the upstream machine answers.
        let response = match local_tool_call_parts(&line) {
            Some((id, name, arguments)) => local_db_tool(&manager, id, name, arguments),
            None => tools_list_response(&server, &line),
        };
        if let Some(response) = response {
            writeln!(std::io::stdout(), "{response}")
                .map_err(|e| RelateError::new(e.to_string()))?;
            std::io::stdout()
                .flush()
                .map_err(|e| RelateError::new(e.to_string()))?;
        }
    }
    Ok(())
}

/// The local form's db-family tool calls (same interception rule as the
/// relay's `tool_call_parts`, restricted to the db vocabulary).
fn local_tool_call_parts(line: &str) -> Option<(Value, String, Value)> {
    let parts = tool_call_parts(line)?;
    match parts.1.as_str() {
        "db_list" | "db_open" | "db_close" => Some(parts),
        _ => None,
    }
}

fn local_db_tool(
    manager: &std::sync::Arc<StoreManager>,
    id: Value,
    name: String,
    arguments: Value,
) -> Option<String> {
    let outcome: Result<Value, RelateError> = match name.as_str() {
        "db_list" => {
            let stores: Vec<Value> = manager
                .list()
                .into_iter()
                .map(|store| {
                    json!({
                        "database": store.database,
                        "reads": store.reads,
                        "writes": store.writes,
                        "mode": store.mode,
                    })
                })
                .collect();
            Ok(json!({"stores": stores}))
        }
        "db_open" => {
            let target = arguments
                .get("database")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let create = arguments
                .get("create")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            manager
                .open(target, create, crate::manager::StoreConfig::default())
                .map(|info| {
                    json!({
                        "database": info.database,
                        "mode": info.mode,
                    })
                })
        }
        "db_close" => {
            let target = arguments
                .get("database")
                .and_then(Value::as_str)
                .unwrap_or_default();
            manager
                .close(target)
                .map(|closed| json!({"closed": closed}))
        }
        _ => return None,
    };
    Some(match outcome {
        Ok(result) => success_line(id, &result),
        Err(error) => error_line(id, error.message()),
    })
}
