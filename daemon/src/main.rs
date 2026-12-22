//! `relate daemon start | stop | status`
//! `relate --database ./project-a.rl "MATCH (n) RETURN n"`

use relate_daemon::{launch, request, serve, shutdown, status, RelateError, StoreManager};
use serde_json::{json, Value};
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(output) => {
            if !output.is_empty() {
                println!("{output}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("relate: {error}");
            ExitCode::from(1)
        }
    }
}

fn run(args: Vec<String>) -> Result<String, RelateError> {
    let mut runtime = default_runtime();
    let mut database = None;
    let mut read_only = false;
    let mut foreground = false;
    let mut position = 0;
    let mut rest = Vec::new();
    while position < args.len() {
        let arg = &args[position];
        match arg.as_str() {
            "--runtime" | "--database" => {
                let value = args
                    .get(position + 1)
                    .ok_or_else(|| RelateError::new(format!("{arg} needs a value")))?;
                if arg == "--runtime" {
                    runtime = PathBuf::from(value);
                } else {
                    database = Some(value.clone());
                }
                position += 2;
            }
            "--read-only" => {
                read_only = true;
                position += 1;
            }
            "--foreground" => {
                foreground = true;
                position += 1;
            }
            "--help" | "-h" => return Ok(HELP.to_string()),
            _ if arg.starts_with('-') => {
                return Err(RelateError::new(format!("unknown argument {arg}")));
            }
            _ => {
                rest.push(arg.clone());
                position += 1;
            }
        }
    }

    if rest.first().map(String::as_str) == Some("mcp") {
        let Some(database) = database.clone() else {
            return Err(RelateError::new("mcp needs --database PATH"));
        };
        return relate_daemon::serve_mcp_stdio(&runtime, &database).map(|_| String::new());
    }

    if rest.first().map(String::as_str) == Some("daemon") {
        let action = rest.get(1).map(String::as_str).unwrap_or("status");
        return match action {
            "start" if foreground => {
                serve(&runtime)?;
                Ok(String::new())
            }
            "start" => {
                launch(&runtime)?;
                Ok(status(&runtime).to_string())
            }
            "stop" => {
                shutdown(&runtime)?;
                Ok(status(&runtime).to_string())
            }
            "status" => Ok(status(&runtime).to_string()),
            "list" => {
                let stores = request(&runtime, "list_stores", json!({}))?;
                Ok(stores.to_string())
            }
            other => Err(RelateError::new(format!(
                "unknown daemon command {other}; expected start, stop, status, or list"
            ))),
        };
    }

    let Some(database) = database else {
        return Err(RelateError::new(
            "pass --database, or use `relate daemon start`",
        ));
    };
    if rest.is_empty() {
        return Err(RelateError::new("pass a Cypher query"));
    }
    let cypher = rest.join(" ");
    let call = relate_daemon::QueryCall {
        runtime: &runtime,
        database: &database,
        cypher: &cypher,
        read_only,
    };
    let result = relate_daemon::route(&call, |call| {
        // The local fallback: one in-process StoreManager touch. It takes
        // the store's writer lease (a write query) or opens beside any
        // writer (read-only), and drops with the process.
        let manager = StoreManager::new();
        let result = manager.execute(call.database, call.cypher, call.read_only)?;
        serde_json::to_value(result).map_err(|error| RelateError::new(error.to_string()))
    })?;
    Ok(pretty(&result))
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn default_runtime() -> PathBuf {
    if let Ok(dir) = env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("relate");
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".local/share/relate/daemon");
        }
    }
    env::temp_dir().join("relate-daemon")
}

const HELP: &str = "\
relate daemon start [--runtime DIR]
relate daemon stop [--runtime DIR]
relate daemon status [--runtime DIR]
relate daemon list [--runtime DIR]
relate mcp --database PATH [--runtime DIR]
relate --database PATH [--read-only] [--runtime DIR] CYPHER

One process owns every store. --database is the argument of a call.
";
