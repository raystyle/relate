//! 三面适配器:每库一端口的 TCP 面(Bolt / HTTP)。
//!
//! 端口分配按 OS:bind(`127.0.0.1:0`) 让内核挑空闲端口,读回实际端口
//! 写进 `list_stores`(不自管理静态区间)。endpoint 生命周期跟 registry
//! 条目走:`close` 移除条目时 Drop 置 stop 旗 → accept 循环 10ms 内退
//! 出,已接连接自然跑完。
//!
//! 协议机不自己写:每连接走上游 `serve_conn`/`serve_handler`(完整
//! transport 栈),连接线程用引擎 worker 的栈预算。accept 循环不能用上
//! 游 `serve_capped`——它对 accept 错误无限重试,关不掉;daemon 自己的
//! 循环以 stop 旗收口,连接准入仍走上游 `ConnectionCap`。
//!
//! token 模型:一 daemon 一生成 token 三面共用(上游 serve 的生成语
//! 义,Basic user=relate),`list_stores`/`status` 公布——多库本地工具
//! 场景下 per-store token 是过度设计,loopback 明文前提也轻。

use crate::error::RelateError;
use crate::manager::StoreManager;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The accept-loop tick: how fast a `stop` ends the loop.
const POLL: Duration = Duration::from_millis(10);

/// One store's TCP endpoint. Dropping it stops the accept loop (the
/// stop flag flips; the loop notices within one POLL tick); live
/// connections run to their natural end.
pub struct Endpoint {
    /// The address the OS picked for this store's listener.
    pub address: String,
    stop: Arc<AtomicBool>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Bind a per-store listener on an OS-chosen loopback port.
pub fn bind() -> Result<TcpListener, RelateError> {
    TcpListener::bind("127.0.0.1:0")
        .map_err(|error| RelateError::new(format!("binding the per-store listener: {error}")))
}

/// Serve one store's Bolt surface on `listener`.
pub fn serve_bolt(
    manager: &StoreManager,
    database: &str,
    listener: TcpListener,
) -> Result<Endpoint, RelateError> {
    let address = read_address(&listener)?;
    let db = manager
        .database_handle(database)
        .ok_or_else(|| RelateError::new(format!("store {database} is not open")))?;
    let auth = Arc::new(manager.serve_auth());
    let stop = spawn_accept_loop("bolt", database, listener, move |stream| {
        // Plain-text loopback transport, no TLS, no WebSocket: the
        // daemon's Bolt is a local tool surface.
        let transport = relate_bolt::transport::Transport {
            plaintext_allowed: true,
            websocket: None,
            tls: None,
        };
        let config = relate_bolt::protocol::ConnConfig {
            auth: Arc::clone(&auth),
            ..Default::default()
        };
        let conn_db = Arc::clone(&db);
        relate_bolt::transport::serve_conn(stream, &transport, conn_db, config)
            .map_err(|e| RelateError::new(e.to_string()))
    })?;
    Ok(Endpoint { address, stop })
}

/// Serve one store's HTTP Query API v2 surface on `listener`.
pub fn serve_http(
    manager: &StoreManager,
    database: &str,
    listener: TcpListener,
) -> Result<Endpoint, RelateError> {
    let address = read_address(&listener)?;
    let db = manager
        .database_handle(database)
        .ok_or_else(|| RelateError::new(format!("store {database} is not open")))?;
    let auth = Arc::new(manager.serve_auth());
    let stop = spawn_accept_loop("http", database, listener, move |stream| {
        // The loopback config: the daemon's shared generated token,
        // default admission limits. One request per connection is the
        // upstream contract (`serve_handler` closes after the reply).
        let config = relate_http::HttpConfig::new((*auth).clone());
        let conn_db = Arc::clone(&db);
        relate_http::serve_handler(&conn_db, stream, &config)
            .map_err(|e| RelateError::new(e.to_string()))
    })?;
    Ok(Endpoint { address, stop })
}

/// Serve one store's streamable HTTP MCP surface on `listener`. The
/// upstream `McpServer` over the real store, one JSON-RPC response per
/// POST (stateless), Basic auth with the daemon's shared token.
pub fn serve_mcp(
    manager: &StoreManager,
    database: &str,
    listener: TcpListener,
) -> Result<Endpoint, RelateError> {
    let address = read_address(&listener)?;
    let db = manager
        .database_handle(database)
        .ok_or_else(|| RelateError::new(format!("store {database} is not open")))?;
    let auth = manager.serve_auth();
    let config = relate_mcp::McpServerConfig {
        transport: relate_mcp::Transport::Stdio,
        auth,
        ..relate_mcp::McpServerConfig::default()
    };
    let server = Arc::new(
        relate_mcp::McpServer::new_shared(Arc::clone(&db), config)
            .map_err(|error| RelateError::new(error.to_string()))?,
    );
    // The transport field says Stdio (no listener of its own is spun up
    // inside McpServer); the daemon's stop-flag accept loop delegates
    // each connection to the upstream per-connection HTTP handler.
    let server_for_conn = Arc::clone(&server);
    let stop = spawn_accept_loop("mcp", database, listener, move |stream| {
        relate_mcp::serve_mcp_conn(&server_for_conn, stream)
            .map_err(|e| RelateError::new(e.to_string()))
    })?;
    Ok(Endpoint { address, stop })
}

fn read_address(listener: &TcpListener) -> Result<String, RelateError> {
    listener
        .local_addr()
        .map(|addr| addr.to_string())
        .map_err(|error| RelateError::new(format!("reading the bound address: {error}")))
}

/// The daemon's cooperative accept loop, shared by the TCP faces: stop
/// flag + nonblocking poll, per-connection thread with the engine
/// worker's stack budget, admission through the upstream cap. The
/// per-connection handler is the face's own; the `serve_one` it runs
/// receives the accepted stream (the `Arc<Database>` rides in its
/// capture, so the loop's copy stays generic).
fn spawn_accept_loop(
    surface: &'static str,
    database: &str,
    listener: TcpListener,
    serve_one: impl Fn(TcpStream) -> Result<(), RelateError> + Send + Sync + 'static,
) -> Result<Arc<AtomicBool>, RelateError> {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    listener
        .set_nonblocking(true)
        .map_err(|error| RelateError::new(format!("nonblocking {surface} listener: {error}")))?;
    let cap = Arc::new(relate_serve::ConnectionCap::new(0));
    std::thread::Builder::new()
        .name(format!("{surface}-accept-{database}"))
        .spawn(move || {
            let serve_one = Arc::new(serve_one);
            while !thread_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let Some(_permit) = cap.try_acquire() else {
                            // Over cap: accept-then-close, the shared
                            // policy.
                            continue;
                        };
                        let serve_one = Arc::clone(&serve_one);
                        let spawn = std::thread::Builder::new()
                            .stack_size(relate::QUERY_WORKER_STACK_BYTES)
                            .spawn(move || {
                                if let Err(error) = serve_one(stream) {
                                    eprintln!("{surface}: connection failed: {error}");
                                }
                            });
                        if spawn.is_err() {
                            eprintln!(
                                "{surface}: connection thread spawn failed; connection dropped"
                            );
                        }
                    }
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            || error.kind() == std::io::ErrorKind::TimedOut =>
                    {
                        std::thread::sleep(POLL);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        // A stopped listener surfaces as an accept error;
                        // only a live one keeps retrying.
                        if thread_stop.load(Ordering::Acquire) {
                            break;
                        }
                        eprintln!("{surface}: accept error: {error}; retrying");
                        std::thread::sleep(POLL);
                    }
                }
            }
        })
        .map_err(|error| {
            RelateError::new(format!("spawning the {surface} accept thread: {error}"))
        })?;
    Ok(stop)
}
