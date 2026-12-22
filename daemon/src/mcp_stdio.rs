//! 三面适配器(二): MCP stdio 薄子进程 —— 本地 agent 的接入形态。
//!
//! Claude Code 的 `.mcp.json` 直接 spawn 这个入口(`relate-daemon mcp
//! --database PATH`):没有 daemon 时它自己开库(写名请求持租约到
//! stdin EOF,与 CLI 探测路由同一语义);daemon 在场时,转发是唯一
//! 保持 "唯一可写进程" 纪律的形态(本地开库会跟 daemon 抢租约)。
//! 上游 `relate_mcp` 的协议机、工具表全部复用——这里只决定每个
//! 工具调用落在哪个进程。
//!
//! 第一版先落本地开库形态(daemon 不在时);daemon 在场时的转发
//! (execute/get_schema 走 JSON-RPC)与 CLI 探测路由同一判定,
//! 下一版接上。

use crate::error::RelateError;
use crate::manager::StoreManager;
use relate_mcp::{McpServer, McpServerConfig, Transport};
use std::io::{BufRead, Write};

/// The MCP stdio entry: one store, one MCP server, stdin-to-EOF.
/// Without a daemon the calls run against a store opened in this
/// process (the lease held until the session ends); with one, every
/// tool call rides the IPC protocol instead.
pub fn serve(database: &str) -> Result<(), RelateError> {
    let manager = StoreManager::new();
    // The local fallback mirrors the CLI's: open (adopt-or-create) in
    // this process, lease held until stdin EOF. A `.rl` bundle beside a
    // foreign writer reports busy here — the same typed vocabulary the
    // CLI surfaces.
    manager.open(database, true, crate::manager::StoreConfig::default())?;
    let db = manager
        .database_handle(database)
        .ok_or_else(|| RelateError::new("the store could not be opened locally"))?;
    let config = McpServerConfig {
        transport: Transport::Stdio,
        ..McpServerConfig::default()
    };
    let server =
        McpServer::new_shared(db, config).map_err(|error| RelateError::new(error.to_string()))?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_stdio(&server, stdin.lock(), stdout.lock())
        .map_err(|error| RelateError::new(error.to_string()))
}

fn serve_stdio(
    server: &McpServer,
    reader: impl BufRead,
    mut writer: impl Write,
) -> Result<(), RelateError> {
    // Upstream's stdio loop shape: every request line gets one
    // response line; notifications get none; EOF ends the session.
    for line in reader.lines() {
        let line = line.map_err(|error| RelateError::new(error.to_string()))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(response) = server.handle_message(&line) {
            writeln!(writer, "{response}").map_err(|e| RelateError::new(e.to_string()))?;
            writer
                .flush()
                .map_err(|e| RelateError::new(e.to_string()))?;
        }
    }
    Ok(())
}
