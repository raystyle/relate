//! 三面适配器(一): Bolt —— 每库一端口。
//!
//! 端口分配按 OS:bind(`127.0.0.1:0`) 让内核挑空闲端口,读回实际端口
//! 写进 `list_stores`(不自管理静态区间)。listener 生命周期跟 registry
//! 条目走:`close` 移除条目时,BoltEndpoint Drop 置 stop 旗 → accept 循
//! 环 10ms 内退出,已接连接自然跑完。
//!
//! 协议机不自己写:每连接走上游 `relate_bolt::serve_conn`(完整
//! transport 栈:握手/超时/帧),连接线程用上游 CONNECTION_STACK_BYTES
//! 栈预算(引擎 worker 的同款)。accept 循环不能用上游 `serve_capped`
//! ——它对 accept 错误无限重试,关不掉;daemon 自己的循环以 stop 旗
//! 收口,连接准入仍走上游 `ConnectionCap`。

use crate::error::RelateError;
use crate::manager::StoreManager;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// The accept-loop tick: how fast a `stop` ends the loop.
const POLL: Duration = Duration::from_millis(10);

/// One store's Bolt endpoint. Dropping it stops the accept loop (the
/// stop flag flips; the loop notices within one POLL tick); live
/// connections run to their natural end.
pub struct BoltEndpoint {
    /// The address the OS picked for this store's listener.
    pub address: String,
    stop: Arc<AtomicBool>,
}

impl Drop for BoltEndpoint {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Bind the per-store Bolt listener on an OS-chosen loopback port.
pub fn bind() -> Result<TcpListener, RelateError> {
    TcpListener::bind("127.0.0.1:0")
        .map_err(|error| RelateError::new(format!("binding the per-store Bolt listener: {error}")))
}

/// Serve one store's Bolt surface on `listener`: the daemon's own accept
/// loop (stop-flag cooperative), each connection on its own thread with
/// the upstream stack budget, running upstream `serve_conn`.
pub fn serve(
    manager: &StoreManager,
    database: &str,
    listener: TcpListener,
) -> Result<BoltEndpoint, RelateError> {
    let address = listener
        .local_addr()
        .map_err(|error| RelateError::new(format!("reading the bound Bolt address: {error}")))?
        .to_string();
    let db = manager
        .database_handle(database)
        .ok_or_else(|| RelateError::new(format!("store {database} is not open")))?;
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    listener
        .set_nonblocking(true)
        .map_err(|error| RelateError::new(format!("nonblocking Bolt listener: {error}")))?;
    let cap = Arc::new(relate_serve::ConnectionCap::new(
        relate_bolt::cli_args::DEFAULT_MAX_CONNECTIONS,
    ));
    std::thread::Builder::new()
        .name(format!("bolt-accept-{database}"))
        .spawn(move || accept_loop(listener, thread_stop, db, cap))
        .map_err(|error| RelateError::new(format!("spawning the Bolt accept thread: {error}")))?;
    Ok(BoltEndpoint { address, stop })
}

fn accept_loop(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    db: Arc<relate::Database>,
    cap: Arc<relate_serve::ConnectionCap>,
) {
    let transport = relate_bolt::transport::Transport {
        plaintext_allowed: true,
        websocket: None,
        tls: None,
    };
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                let Some(_permit) = cap.try_acquire() else {
                    // Over cap: accept-then-close, the shared policy.
                    continue;
                };
                let db = Arc::clone(&db);
                let transport = transport.clone_transport();
                let stack = relate::QUERY_WORKER_STACK_BYTES;
                let spawn = std::thread::Builder::new()
                    .stack_size(stack)
                    .spawn(move || {
                        let _ = relate_bolt::transport::serve_conn(
                            stream,
                            &transport,
                            db,
                            Default::default(),
                        );
                    });
                if spawn.is_err() {
                    eprintln!("bolt: connection thread spawn failed; connection dropped");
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
                // A stopped listener surfaces as an accept error; only a
                // live one keeps retrying.
                if stop.load(Ordering::Acquire) {
                    break;
                }
                eprintln!("bolt: accept error: {error}; retrying");
                std::thread::sleep(POLL);
            }
        }
    }
}

/// Clone helper: upstream `Transport` has no `Clone` (it holds `Arc`s);
/// the daemon's loop rebuilds it per connection instead.
trait CloneTransport {
    fn clone_transport(&self) -> relate_bolt::transport::Transport;
}

impl CloneTransport for relate_bolt::transport::Transport {
    fn clone_transport(&self) -> relate_bolt::transport::Transport {
        relate_bolt::transport::Transport {
            tls: self.tls.clone(),
            plaintext_allowed: self.plaintext_allowed,
            websocket: self.websocket.clone(),
        }
    }
}
