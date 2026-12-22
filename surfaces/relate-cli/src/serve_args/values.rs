//! `serve`'s per-value parsers — one named parser per value grammar,
//! each with the module's "serve {flag} expects …, got {value:?}" message
//! policy. Split from the arg loop (serve_args.rs) so the loop and the
//! `ServeCmd` value stay that file's concern.

use super::normalize_host;
#[cfg(feature = "mcp")]
use super::McpMode;
use crate::parse_error::ParseError;
#[cfg(any(feature = "http", feature = "bolt"))]
use relate_serve::origin::OriginFlagValue;

/// The module's message frame, stated once: `serve {flag} expects
/// {what}, got {value:?}` — the frame every parser below names its
/// grammar through.
fn expects_value(flag: &str, what: &str, value: &str) -> String {
    format!("serve {flag} expects {what}, got {value:?}")
}

/// [`expects_value`] with the grammar's own reason appended.
fn expects(flag: &str, what: &str, value: &str, reason: impl std::fmt::Display) -> String {
    format!("{}: {reason}", expects_value(flag, what, value))
}

/// `--expression-memory-limit`'s value parse (ADR-0463): the query path's
/// `parse_expression_memory_limit` grammar — bytes, mb/mib/gb/gib, or the
/// `none`/`0` opt-out — with the module's "serve {flag} expects …" policy.
pub(super) fn parse_expression_size(flag: &str, value: &str) -> Result<u64, ParseError> {
    relate::parse_expression_memory_limit(value)
        .map_err(|e| expects(flag, "a size (bytes, mb/mib/gb/gib, or none)", value, e).into())
}

/// `--logical-graph-size-limit`'s value parse (ADR-0390): the query path's size
/// grammar through `relate::parse_memory_limit`, with the module's
/// "serve {flag} expects …, got {value:?}" message policy stated once —
/// the named sibling of [`parse_count`], so every value-taking serve flag
/// routes through a named parser.
pub(super) fn parse_size(flag: &str, value: &str) -> Result<u64, ParseError> {
    relate::parse_memory_limit(value)
        .map_err(|e| expects(flag, "a size (bytes or mb/mib/gb/gib)", value, e).into())
}

pub(super) fn parse_count(flag: &str, value: &str) -> Result<u64, ParseError> {
    value
        .parse::<u64>()
        .map_err(|_| expects_value(flag, "a non-negative integer", value).into())
}

/// `--max-traversal-depth`'s value (LABS-610): an integer, with the range
/// decision delegated to the engine's one enforcer
/// (`require_traversal_depth`) and the module's named-parser message
/// policy kept, like [`parse_count`].
pub(super) fn parse_traversal_depth(flag: &str, value: &str) -> Result<u32, ParseError> {
    let n = value
        .parse::<u32>()
        .map_err(|_| expects_value(flag, "a non-negative integer", value))?;
    // The engine's enforcer authors the full rejection; keep its reason
    // (it already names the bound) minus its own `invalid <flag>: `
    // prefix, which this module's frame supplies, instead of re-authoring
    // the sentence.
    relate::require_traversal_depth(flag, n).map_err(|e| {
        let reason = crate::env::semantic_message(e);
        let reason = reason
            .strip_prefix(&format!("invalid {flag}: "))
            .unwrap_or(&reason);
        expects(flag, "a hop count", value, reason).into()
    })
}

/// `--durability-mode`'s value (ADR-0470): the engine's mode grammar
/// through `DurabilityMode::from_str` — the one statement of the
/// `full`/`everysecond`/`snapshot` vocabulary — with the module's
/// named-parser message policy: the engine's own reason names the
/// expected values, so this wrapper only names the flag and the value.
pub(super) fn parse_durability_mode(
    flag: &str,
    value: &str,
) -> Result<relate::DurabilityMode, ParseError> {
    value
        .parse::<relate::DurabilityMode>()
        .map_err(|e| expects(flag, "a durability mode", value, e).into())
}

// ADR-0163, ADR-0834: the query session's `--snapshot-format` parser
// (flags.rs) — a built-in codec name, or an installed codec extension's
// format resolved at setup — so serve and the query session cannot drift
// on one store.
pub(super) fn parse_snapshot_format(
    flag: &str,
    value: &str,
) -> Result<crate::flags::SnapshotFormat, ParseError> {
    crate::flags::parse_session_format(value)
        .map_err(|e| expects(flag, "a snapshot format", value, e).into())
}

// Live only through a surface feature (the `--http`/`--bolt` port flags
// and mcp's keyword/port split); a serve-only build knows no port flag
// (LABS-638).
#[cfg(feature = "surface")]
pub(super) fn parse_port(flag: &str, value: &str) -> Result<u16, ParseError> {
    // The parser proper is relate-serve's, shared with the container
    // entrypoint; here only the error type adapts.
    relate_serve::parse_port(flag, value).map_err(Into::into)
}

/// The `--mcp` value (LABS-381, ADR-0368): the `stdio` keyword selects the
/// foreground stdio transport; anything else is the streamable-HTTP transport's port
/// through the shared port parser — a typo like `stio` or `standrd` is a
/// loud usage error, never a silent default. The parse is pure so the
/// keyword/port split is unit-testable without a process.
#[cfg(feature = "mcp")]
pub(super) fn parse_mcp(flag: &str, value: &str) -> Result<McpMode, ParseError> {
    if value == "stdio" {
        return Ok(McpMode::Stdio);
    }
    match parse_port(flag, value) {
        Ok(port) => Ok(McpMode::Http(port)),
        // The shared port parser's own reason (non-numeric, out of range) is
        // kept verbatim; the wrapper only adds the keyword the port-shaped
        // error cannot know about.
        Err(err) => Err(format!("{err} (or stdio)").into()),
    }
}

/// `--tools`'s value parse (ADR-0912): delegates to [`relate_mcp::OntologyToolsMode`]'s
/// `FromStr` (whose error names only the accepted values) and wraps it in the
/// module's one `expects` frame so the CLI owns flag/value wording.
#[cfg(feature = "mcp")]
pub(super) fn parse_ontology_tools_mode(
    flag: &str,
    value: &str,
) -> Result<relate_mcp::OntologyToolsMode, ParseError> {
    value
        .parse::<relate_mcp::OntologyToolsMode>()
        .map_err(|reason| expects(flag, "an ontology tools mode", value, reason).into())
}

/// [`value_flag`]'s pass-through parser for a string-valued flag (`--auth`,
/// `--bolt-identity`).
pub(super) fn parse_string(_flag: &str, value: &str) -> Result<String, ParseError> {
    Ok(value.to_string())
}

/// [`value_flag`]'s host parser: the one `--host` normalization.
pub(super) fn parse_host(_flag: &str, value: &str) -> Result<String, ParseError> {
    Ok(normalize_host(value))
}

/// The one browser-Origin value parse both origin flags share —
/// `--origin` and `--ws-allow-origin` (round 3, F-1-5; ADR-0459): the
/// module's named-parser pattern, the `parse_size`/`parse_count`/`parse_mcp`
/// sibling. The validity grammar is the shared
/// [`OriginFlagValue::parse`] (round 3, F-1-9); this wrapper only names the
/// flag in the error, the module's message policy, and yields the grammar's
/// typed value so the parse's classification flows into
/// [`ServeCmd::origins`] / [`ServeCmd::ws_allow_origins`] and the policies
/// they build — no builder re-tests the strings (round 4, F-4-2). Pure so
/// the grammar is unit-testable without a process.
#[cfg(any(feature = "http", feature = "bolt"))]
pub(super) fn parse_origin(flag: &str, value: &str) -> Result<OriginFlagValue, ParseError> {
    OriginFlagValue::parse(value).map_err(|reason| format!("serve {flag} {reason}").into())
}
