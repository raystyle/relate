//! Local Relate daemon.
//!
//! Relate keeps a store inside one process (`.relate.lock` / `.writer`).
//! Herdr keeps one background process per user and will not take a socket
//! that still accepts a connection. This crate is that process:
//! `relate daemon start` binds the endpoint, and each later invocation
//! passes `--database` inside the request. The process holds one
//! `relate::Database` per path.

// `deny` (not `forbid`) so the one audited kernel32 FFI block in
// endpoint.rs (`clear_stdio_inherit`) can carry a scoped `unsafe` with
// its SAFETY note; everything else in the crate stays unsafe-free.
// (Crate-local, not in Cargo [lints]: the workspace lints table is
// shared wholesale via `lints.workspace = true`, which 1.99 cannot
// merge with local overrides.)
#![deny(unsafe_code)]

mod cli;
mod daemon;
mod endpoint;
mod engine;
mod error;
mod manager;
mod mcp_stdio;
mod parse;
mod protocol;
mod route;
mod surface;

pub use cli::{handle as cli_handle, handle_with as cli_handle_with};
pub use daemon::{launch, probe, probe_within, request, serve, shutdown, status, Running};
pub use error::RelateError;
pub use manager::StoreManager;
pub use route::{route, QueryCall};
pub mod telemetry;

/// The MCP stdio entry (the `.mcp.json` spawn shape).
pub use mcp_stdio::serve as serve_mcp_stdio;
