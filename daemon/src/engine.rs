//! One `relate::Database` per store path.
//!
//! The daemon process is the only opener. `Database::open` creates a missing
//! store; a read-only write is rejected before that call, so the file is
//! never created.

use crate::error::RelateError;
use relate::{CreateMode, Database, OpenOptions};
use serde::Serialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// A script's canonical wire output: one ADR-0224/0491 envelope per
/// statement (the same shape every JSON surface renders — columnTypes,
/// row-capped rows as objects, stats, notifications, timings, plan).
/// The MCP relay forwards these verbatim.
#[derive(Debug, Clone, Serialize)]
pub struct ScriptWire {
    pub envelopes: Vec<Value>,
}

pub struct Store {
    db: Arc<Database>,
}

impl Store {
    pub fn open(path: &str, create: CreateMode) -> Result<Self, RelateError> {
        let options = OpenOptions {
            create,
            ..OpenOptions::default()
        };
        Database::open_with(path, options)
            .map(|db| Self { db: Arc::new(db) })
            .map_err(engine_error)
    }

    /// The engine handle behind this store, shared with a per-store
    /// surface thread (Bolt). Cloning the `Arc` shares the lease the
    /// daemon holds; it does not open a second store.
    pub fn engine_handle(&self) -> Arc<Database> {
        Arc::clone(&self.db)
    }

    pub fn execute(
        &self,
        cypher: &str,
        timeout: relate::TimeoutPolicy,
    ) -> Result<ScriptWire, RelateError> {
        let statements = relate_splitter::split_executable_statements(cypher);
        if statements.is_empty() {
            return Err(RelateError::new("empty query"));
        }
        let mut connection = self.db.connect().map_err(engine_error)?;
        connection.set_statement_limit(timeout.resolve(None));
        // The canonical per-statement envelope stream (ADR-0224/0491):
        // the same shape every JSON surface renders, so the daemon's IPC
        // and the MCP tools (both forms) never present a second shape.
        // A successful envelope carries `"error": null`; a statement
        // error ends the run (statements before it stay applied) and
        // surfaces as this call's typed error.
        let envelopes = relate::run_script_wire(&mut connection, cypher, None);
        if envelopes.is_empty() {
            return Err(RelateError::new("query failed"));
        }
        if let Some(message) = envelopes
            .last()
            .and_then(|envelope| envelope.get("error"))
            .and_then(Value::as_str)
        {
            return Err(RelateError::new(message));
        }
        Ok(ScriptWire { envelopes })
    }

    pub fn schema(&self, timeout: relate::TimeoutPolicy) -> Result<Value, RelateError> {
        let mut connection = self.db.connect().map_err(engine_error)?;
        connection.set_statement_limit(timeout.resolve(None));
        // The upstream `get_schema` backing, the one reference-server
        // shape (label-keyed map with counts, sampled property types,
        // sampled relationships): the daemon's IPC `get_schema` and the
        // MCP tool (both forms) render exactly this, never a second
        // schema vocabulary.
        let schema = relate_mcp::product::schema::collect_schema(&mut connection, None)
            .map_err(|error| RelateError::new(error.to_string()))?;
        serde_json::to_value(schema).map_err(|error| RelateError::new(error.to_string()))
    }
}

fn engine_error(error: relate::Error) -> RelateError {
    // The typed Locked family carries over as a typed flag — the routing
    // re-probe keys on `is_locked`, never on the message text.
    if matches!(error, relate::Error::Locked(_)) {
        RelateError::locked(error.to_string())
    } else {
        RelateError::new(error.to_string())
    }
}
