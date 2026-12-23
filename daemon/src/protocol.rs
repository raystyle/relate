use crate::error::RelateError;
use crate::manager::StoreManager;
use serde_json::{json, Value};

/// One JSON-RPC object in, one object out.
/// The bool is true when the daemon should leave its accept loop.
pub fn dispatch(manager: &StoreManager, line: &str) -> (Value, bool) {
    let request: Value = match serde_json::from_str(line.trim()) {
        Ok(value) => value,
        Err(_) => return (rpc_error(Value::Null, -32700, "parse error"), false),
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    if request.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return (rpc_error(id, -32600, "jsonrpc version must be 2.0"), false);
    }
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    match method {
        "ping" => {
            // Echo the caller's nonce back: with named pipes lacking I/O
            // timeouts, the client bounds a ping with its own deadline and
            // discards answers that do not name its nonce (a reply from a
            // previous daemon instance, or a response delayed past the
            // probe's freshness window).
            let nonce = params.get("nonce").cloned();
            let mut result = json!({"ok": true});
            if let Some(nonce) = nonce {
                result["nonce"] = nonce;
            }
            (rpc_ok(id, result), false)
        }
        "list_stores" => {
            let stores: Vec<Value> = manager
                .list()
                .into_iter()
                .map(|store| {
                    json!({
                        "database": store.database,
                        "reads": store.reads,
                        "writes": store.writes,
                        "mode": store.mode,
                        "timeout_secs": store.config.timeout.default.map(|d| d.as_secs()),
                        "bolt": manager.bolt_address(&store.database),
                        "http": manager.http_address(&store.database),
                        "mcp": manager.mcp_address(&store.database),
                    })
                })
                .collect();
            (rpc_ok(id, json!({"stores": stores})), false)
        }
        "token" => (
            match manager.auth_token() {
                Some(token) => rpc_ok(id, json!({"user": "relate", "token": token})),
                None => rpc_ok(id, Value::Null),
            },
            false,
        ),
        "bolt_start" => {
            match required_database(&params).and_then(|database| manager.bolt_start(database)) {
                Ok(address) => (rpc_ok(id, json!({"bolt": address})), false),
                Err(error) => (rpc_error(id, -32000, error.message()), false),
            }
        }
        "http_start" => {
            match required_database(&params).and_then(|database| manager.http_start(database)) {
                Ok(address) => (rpc_ok(id, json!({"http": address})), false),
                Err(error) => (rpc_error(id, -32000, error.message()), false),
            }
        }
        "mcp_start" => {
            match required_database(&params).and_then(|database| manager.mcp_start(database)) {
                Ok(address) => (rpc_ok(id, json!({"mcp": address})), false),
                Err(error) => (rpc_error(id, -32000, error.message()), false),
            }
        }
        "open" => {
            let create = params
                .get("create")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            match required_database(&params).and_then(|database| {
                manager.open(database, create, crate::manager::StoreConfig::default())
            }) {
                Ok(info) => (
                    rpc_ok(
                        id,
                        json!({
                            "database": info.database,
                            "mode": info.mode,
                            "timeout_secs": info.config.timeout.default.map(|d| d.as_secs()),
                        }),
                    ),
                    false,
                ),
                Err(error) => (rpc_error(id, -32000, error.message()), false),
            }
        }
        "close" => match required_database(&params).and_then(|database| manager.close(database)) {
            Ok(closed) => (rpc_ok(id, json!({"closed": closed})), false),
            Err(error) => (rpc_error(id, -32000, error.message()), false),
        },
        "execute" => match execute(manager, &params) {
            Ok(result) => (
                rpc_ok(id, serde_json::to_value(result).unwrap_or(Value::Null)),
                false,
            ),
            Err(error) => (rpc_error(id, -32000, error.message()), false),
        },
        "get_schema" => {
            match required_database(&params).and_then(|database| manager.schema(database)) {
                Ok(schema) => (rpc_ok(id, schema), false),
                Err(error) => (rpc_error(id, -32000, error.message()), false),
            }
        }
        "shutdown" => (rpc_ok(id, json!({"stopping": true})), true),
        "" => (rpc_error(id, -32600, "missing method"), false),
        _ => (rpc_error(id, -32601, "method not found"), false),
    }
}

fn execute(
    manager: &StoreManager,
    params: &Value,
) -> Result<crate::engine::ScriptWire, RelateError> {
    let database = required_database(params)?;
    let cypher = params
        .get("cypher")
        .and_then(Value::as_str)
        .ok_or_else(|| RelateError::new("cypher is required"))?;
    let read_only = params
        .get("read_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    manager.execute(database, cypher, read_only)
}

fn required_database(params: &Value) -> Result<&str, RelateError> {
    params
        .get("database")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RelateError::new("database is required"))
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("relate-rpc-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn db(dir: &std::path::Path, name: &str) -> String {
        dir.join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn unknown_method_and_shutdown_flag() {
        let manager = StoreManager::new();
        let (response, stop) = dispatch(
            &manager,
            r#"{"jsonrpc":"2.0","id":1,"method":"nope","params":{}}"#,
        );
        assert!(!stop);
        assert_eq!(response["error"]["code"], -32601);
        let (response, stop) = dispatch(
            &manager,
            r#"{"jsonrpc":"2.0","id":2,"method":"shutdown","params":{}}"#,
        );
        assert!(stop);
        assert_eq!(response["result"]["stopping"], true);
    }

    #[test]
    fn ping_echoes_the_callers_nonce_or_omits_it() {
        let manager = StoreManager::new();
        let (response, _) = dispatch(&manager, &request(1, "ping", json!({"nonce": 424242u64})));
        assert_eq!(response["result"]["nonce"], 424242);
        let (response, _) = dispatch(&manager, &request(2, "ping", json!({})));
        assert!(response["result"].get("nonce").is_none());
        assert_eq!(response["result"]["ok"], true);
    }

    fn request(id: u64, method: &str, params: Value) -> String {
        serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .unwrap()
    }

    #[test]
    fn execute_uses_the_database_argument() {
        let dir = scratch();
        let manager = StoreManager::new();
        let (response, _) = dispatch(
            &manager,
            &request(
                1,
                "execute",
                json!({
                    "database": db(&dir, "a.rl"),
                    "cypher": "CREATE (n:Person {name: 'Ada'})",
                }),
            ),
        );
        assert!(response.get("error").is_none(), "{response}");
        let (response, _) = dispatch(
            &manager,
            &request(
                2,
                "execute",
                json!({
                    "database": db(&dir, "b.rl"),
                    "cypher": "MATCH (n) RETURN count(n)",
                    "read_only": true,
                }),
            ),
        );
        // read_only + missing store is refused (MustExist): a typo'd path
        // cannot conjure an empty store out of a read.
        assert!(!response.get("error").is_none(), "{response}");
        assert_eq!(manager.list().len(), 1);
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn open_controls_creation_and_reports_the_lease() {
        let dir = scratch();
        let manager = StoreManager::new();
        // open with create=false on a missing store fails (MustExist).
        let (response, _) = dispatch(
            &manager,
            &request(
                1,
                "open",
                json!({"database": db(&dir, "missing.rl"), "create": false}),
            ),
        );
        assert!(response.get("error").is_some(), "{response}");
        assert!(manager.list().is_empty());
        // open with create=true adopts or creates, and reports mode.
        let (response, _) = dispatch(
            &manager,
            &request(
                2,
                "open",
                json!({"database": db(&dir, "fresh.rl"), "create": true}),
            ),
        );
        assert!(response.get("error").is_none(), "{response}");
        assert_eq!(response["result"]["mode"], "writable");
        // The registry entry carries the lease: list names it.
        let (response, _) = dispatch(&manager, &request(3, "list_stores", json!({})));
        assert_eq!(
            response["result"]["stores"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|s| s["database"].as_str().unwrap_or("").ends_with("fresh.rl"))
                .count(),
            1
        );
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_bad_json_and_the_wrong_version() {
        let manager = StoreManager::new();
        let (response, stop) = dispatch(&manager, "not json");
        assert!(!stop);
        assert_eq!(response["error"]["code"], -32700);
        let (response, _) = dispatch(&manager, r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#);
        assert_eq!(response["error"]["code"], -32600);
    }

    #[test]
    fn schema_and_close_round_trip() {
        let dir = scratch();
        let manager = StoreManager::new();
        let (response, _) = dispatch(
            &manager,
            &request(
                1,
                "execute",
                json!({
                    "database": db(&dir, "a.rl"),
                    "cypher": "CREATE (n:Person {name: 'Ada'})",
                }),
            ),
        );
        assert!(response.get("error").is_none(), "{response}");
        let (response, _) = dispatch(
            &manager,
            &request(2, "get_schema", json!({"database": db(&dir, "a.rl")})),
        );
        // The one reference-server schema shape: label-keyed, counts and
        // sampled property types — same as the MCP tool's output.
        assert_eq!(response["result"]["Person"]["type"], "node");
        assert_eq!(
            response["result"]["Person"]["properties"]["name"]["type"],
            "String"
        );
        let (response, _) = dispatch(
            &manager,
            &request(3, "close", json!({"database": db(&dir, "a.rl")})),
        );
        assert_eq!(response["result"]["closed"], true);
        assert!(manager.list().is_empty());
        let (response, _) = dispatch(
            &manager,
            &request(
                4,
                "execute",
                json!({
                    "database": db(&dir, "new.rl"),
                    "cypher": "CREATE (n:X)",
                    "read_only": true,
                }),
            ),
        );
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("read-only"));
        assert!(manager.list().is_empty());
        drop(manager);
        let _ = std::fs::remove_dir_all(dir);
    }
}
