//! CLI 探测路由: ping 在则走协议,不在则本地开库。
//!
//! 五步:
//! 1. probe daemon — 在则一切请求走 IPC 协议
//! 2. 不在且非 `--read-only` — 本地开库(持有写租约)
//! 3. 本地开库报 Locked → 再 probe 盖空窗(daemon 与探测互相错过),
//!    probe 这次通了就走协议,仍不通则错误上抛
//! 4. 陈旧 socket → `endpoint::prepare_socket_path` 的既有判定(marker
//!    身份匹配 + connect 探活)清理或确认存活,不自创第二套
//! 5. `--read-only` 可与 daemon 并存 —— 但只对目录库成立:单文件 `.rl`
//!    store 在写者持有期间任何打开都被拒(上游 limitations)。按路径
//!    形态分流:目录 → read-only 并存;文件 → 无写者时本地开,有写者
//!    时明示 busy

use crate::daemon;
use crate::endpoint;
use crate::error::RelateError;
use serde_json::{json, Value};

/// One query run through the routing decision.
pub struct QueryCall<'a> {
    pub runtime: &'a std::path::Path,
    pub database: &'a str,
    pub cypher: &'a str,
    pub read_only: bool,
}

/// Route one query: probe the daemon, then either send it over IPC or
/// open the store locally through `local`.
pub fn route(
    call: &QueryCall<'_>,
    local: impl FnOnce(&QueryCall<'_>) -> Result<Value, RelateError>,
) -> Result<Value, RelateError> {
    match daemon::probe(call.runtime) {
        Ok(()) => protocol(call),
        Err(_) => stale_socket_then_local(call, local),
    }
}

/// Step 4: the socket path may name a daemon that answered our probe too
/// slowly, or a stale marker from a dead one. `prepare_socket_path`'s
/// connect probe decides: a live peer keeps the name (we route through
/// it), a stale marker is removed (we go local).
fn stale_socket_then_local(
    call: &QueryCall<'_>,
    local: impl FnOnce(&QueryCall<'_>) -> Result<Value, RelateError>,
) -> Result<Value, RelateError> {
    let socket = endpoint::socket_path(call.runtime);
    if socket.exists() {
        match endpoint::prepare_socket_path(&socket) {
            // The connect probe reached a live daemon after all.
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                return protocol(call);
            }
            Err(error) => return Err(error.into()),
            // Stale marker removed — no daemon.
            Ok(()) => {}
        }
    }
    local_or_busy(call, local)
}

/// Steps 2/3/5 without the daemon: read-only opens beside any live
/// writer (directory stores) or succeeds only when nobody holds the
/// bundle; a write takes the lease, and a locked failure re-probes to
/// cover the daemon handoff window.
fn local_or_busy(
    call: &QueryCall<'_>,
    local: impl FnOnce(&QueryCall<'_>) -> Result<Value, RelateError>,
) -> Result<Value, RelateError> {
    match local(call) {
        Ok(value) => Ok(value),
        Err(error) if call.read_only && error.is_locked() && is_bundle_path(call.database) => {
            Err(RelateError::new(format!(
                "{} is a single-file store held by another writer; \
                 stop that writer or query it through a running daemon",
                call.database
            )))
        }
        // Step 3: the write lease was taken between our probe and this
        // open — most plausibly the daemon's. Probe again; an answer
        // routes through it.
        Err(error) if error.is_locked() => match daemon::probe(call.runtime) {
            Ok(()) => protocol(call),
            Err(_) => Err(error),
        },
        Err(error) => Err(error),
    }
}

/// The IPC arm: send the execute request to the daemon.
fn protocol(call: &QueryCall<'_>) -> Result<Value, RelateError> {
    daemon::request(
        call.runtime,
        "execute",
        json!({
            "database": call.database,
            "cypher": call.cypher,
            "read_only": call.read_only,
        }),
    )
}

/// Path-form split (step 5): the same extension test the engine's
/// bundle-open uses (`rl`, and its legacy `cl` spelling), so the CLI and
/// the engine never disagree about what a "single-file store" is.
fn is_bundle_path(database: &str) -> bool {
    std::path::Path::new(database)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rl") || ext.eq_ignore_ascii_case("cl"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_paths_split_on_extension() {
        assert!(is_bundle_path("store.rl"));
        assert!(is_bundle_path("STORE.RL"));
        assert!(is_bundle_path("legacy.cl"));
        assert!(is_bundle_path("dir/store.rl"));
        assert!(!is_bundle_path("store-directory"));
        assert!(!is_bundle_path("store.rl2"));
        assert!(!is_bundle_path("noext/store."));
    }
}
