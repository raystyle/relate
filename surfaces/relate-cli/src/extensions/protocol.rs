//! The command mount's wire data (ADR-0447): the read deadline and the
//! mount's caps.
//!
//! A command-kind extension is a child process the host runs to walk an
//! external source while the host alone owns the `Database` (LABS-466).
//! The child's std pipes are [`relate_codec_host::child`]'s: it spawns the
//! executable — no shell, no argv — and writes it exactly one request
//! envelope, its resolved flag values as a parsed JSON object, never raw
//! argv and never a store path (ADR-0430 §6). All store writes flow through
//! the host-owned `Database`; the child's only power is the MCP requests it
//! writes (`extensions::mcp`, ADR-0442).
//!
//! The manifest's `protocol` names the MCP revision this mount serves
//! ([`relate_wire::mcp::MCP_PROTOCOL_VERSION`]) — one protocol fact, not
//! two: the value the manifest declares is the `initialize` handshake's
//! `protocolVersion`. [`Caps`] states the mount's caps once for both
//! directions of the pipe.
//!
//! The child's lifecycle — the spawn, the envelope, the stderr drain, the
//! reap and the exit classification — is [`relate_codec_host::child`]'s,
//! shared with the codec bridge; every
//! [`ChildError`](relate_codec_host::child::ChildError) renders as one
//! `Error:` line and exits 1 (ADR-0430 §5). The exit-2 usage class (manifest and flag problems,
//! ADR-0429 §5) is the registry's and the host parser's, not this module's.

use std::time::Duration;

use relate_wire::mcp::CapsFacts;

// The mount's caps, stated once for both sides of the pipe (ADR-0430 §4):
// the wire kit (`relate-wire`) owns the numbers — the host enforces
// them, the first-party children chunk and refuse against them — and this
// module re-exports them as the host's admission vocabulary.
pub(crate) use relate_wire::{
    MAX_ROWS_PER_STATEMENT, MAX_STATEMENTS, MAX_STATEMENT_BYTES, MAX_STREAM_BYTES,
};

/// How long the mount's handshake window waits for the child's first request
/// line — the read bound before `initialize` arrives (ADR-0442's deferred
/// read deadline, closed here). A child that takes its envelope and then
/// holds its pipes without writing its first request is stalled, not slow:
/// the read fails the run with its own refusal instead of hanging the host.
/// Once the first request has established the session, the mount reads
/// without a bound, because a working child may do arbitrarily expensive
/// work before its first tool call. The `check` verb uses the same value as
/// its per-stage bound (its tests substitute a short one); as a diagnostic
/// it bounds every stage, where the mount bounds only the handshake — the
/// two differ deliberately.
pub(crate) const READ_DEADLINE: Duration = Duration::from_secs(10);

/// The host-side resource caps one extension run admits (ADR-0430 §4,
/// ADR-0377's semantics): every bound a named constant, every refusal a
/// typed error with pinned text a test asserts.
///
/// [`Caps::MOUNT`] is the shipped set; tests construct tight values so one
/// scripted call crosses each bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Caps {
    /// The per-statement byte cap: one statement's bytes, and — in the
    /// response direction — the most bytes one result line may carry. The
    /// request line is read under the framing bound derived from it
    /// ([`Self::mcp_request_bytes`]), so a statement at this cap always fits
    /// one request.
    pub(crate) statement_bytes: u64,
    /// The rows-per-statement cap: the most parameter rows one
    /// `write_cypher` call may carry.
    pub(crate) rows_per_statement: usize,
    /// The statements-per-call cap: the most statements one `batch_cypher`
    /// call admits.
    pub(crate) statements: usize,
    /// The whole-run stream cap: the most JSON-RPC bytes a `whole-import`
    /// session's request stream may carry, counted line by line before
    /// decode (ADR-0598). A `per-batch` session runs uncapped across the
    /// session — this number does not apply to it.
    pub(crate) stream_bytes: u64,
}

impl Caps {
    /// The shipped caps (ADR-0430 §4) — the wire kit's stated numbers,
    /// enforced here (the one home both sides read).
    pub(crate) const MOUNT: Self = Self {
        statement_bytes: MAX_STATEMENT_BYTES,
        rows_per_statement: MAX_ROWS_PER_STATEMENT,
        statements: MAX_STATEMENTS,
        stream_bytes: MAX_STREAM_BYTES,
    };

    /// The mount's per-request framing cap: the statement cap plus the wire
    /// kit's JSON envelope allowance, from the kit's one derivation. The
    /// session's capped line read and the published
    /// [`CapsFacts::max_request_bytes`] both use this, so a statement at the
    /// published statement cap always fits one request line.
    pub(crate) fn mcp_request_bytes(self) -> u64 {
        relate_wire::mcp::request_bytes_cap(self.statement_bytes)
    }

    /// The most bytes one MCP *response* line may carry: the statement cap
    /// itself — the same bound the child's capped response read runs under,
    /// so the host can never write a line its child would refuse as
    /// oversized. The request direction is the framing bound above, which
    /// leaves room for the statement's JSON escaping.
    pub(crate) fn mcp_response_bytes(self) -> u64 {
        self.statement_bytes
    }

    /// The MCP `initialize` cap facts: the caps under the names the wire
    /// publishes, plus the framing bound above.
    pub(crate) fn mcp_facts(self) -> CapsFacts {
        CapsFacts {
            max_statement_bytes: self.statement_bytes,
            max_rows_per_statement: self.rows_per_statement,
            max_statements: self.statements,
            max_stream_bytes: self.stream_bytes,
            max_request_bytes: self.mcp_request_bytes(),
        }
    }
}

// The mount's behavior tests live in `tests.rs` (the dir-module pattern the
// extension tree's modules use, LABS-421): the caps, and the spawn, envelope
// and exit refusals the mount drives through `child`.
#[cfg(test)]
mod tests;
