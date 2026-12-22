//! The `serve` argument layer (ADR-0232, LABS-381, ADR-0368): the
//! `ServeCmd` value, its `parse_serve_args` grammar, the compiled-in
//! surface-flag facts, and the once-only flag mechanics (the per-value
//! parsers live in `serve_args/values.rs`) — the parse half
//! of the `serve` command, split from `serve_cmd`'s process orchestration
//! (LABS-392).

/// The default `--host`: loopback only (ADR-0248).
use crate::parse_error::{
    flag_value, is_access_sighting, parse_access_sighting, set_access_once, set_once, ParseError,
};

// The unbound-surface policy only exists where a surface can be compiled.
// A `serve`-only build has no surface to reject, so the module (and its
// call below) is absent rather than an empty enum.
#[cfg(feature = "surface")]
mod unbound;

#[cfg(all(test, feature = "mcp"))]
pub(crate) use unbound::listener_flag_spellings;

mod values;
use values::*;

/// The parsed origin-flag value type (round 4, F-4-2): the shared
/// grammar's typed product ([`OriginFlagValue::parse`]), stored in
/// [`ServeCmd::origins`] / [`ServeCmd::ws_allow_origins`] and built into
/// the surface policies, never re-tested as a string. One import for both
/// browser-facing origin flags (`--origin`, `--ws-allow-origin`).
#[cfg(any(feature = "http", feature = "bolt"))]
use relate_serve::origin::OriginFlagValue;

pub(crate) const DEFAULT_HOST: &str = "127.0.0.1";

/// The `--host` value's one normalization (round 4, F-4-7): the URL
/// spelling of an IPv6 literal — `[::1]` — strips to the bare literal,
/// the one spelling the bind, the loopback predicate, and the rendered
/// URLs all agree on, so `--host [::1]` and `--host ::1` are the same
/// command. A bracketed value around anything else is not a host
/// spelling and passes through unchanged; the bind is the loud failure
/// for a name that never resolves.
fn normalize_host(value: &str) -> String {
    match value
        .strip_prefix('[')
        .and_then(|bare| bare.strip_suffix(']'))
    {
        Some(bare) if bare.parse::<std::net::Ipv6Addr>().is_ok() => bare.to_string(),
        _ => value.to_string(),
    }
}

/// The `--mcp` value (LABS-381, ADR-0368): a typed union, not a port-shaped
/// string — `stdio` serves the MCP stdio transport in the foreground (the way MCP
/// hosts spawn the server), a port serves the streamable-HTTP transport
/// (ADR-0232 §4). One `--mcp` flag picks exactly one transport: the
/// once-only policy rejects combining the two.
#[cfg(feature = "mcp")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum McpMode {
    /// `--mcp stdio`: newline-delimited JSON-RPC on the process's
    /// stdin/stdout until the host closes stdin.
    Stdio,
    /// `--mcp PORT`: the streamable-HTTP transport on `--host:PORT`.
    Http(u16),
}

/// Parsed `serve` command. Each surface port field exists only when its
/// feature is compiled in; the module itself compiles when either is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServeCmd {
    /// The store to serve: a directory, a `.rl` bundle, or `:memory:`.
    pub database: String,
    /// `--host HOST`: the bind host for every served surface (ADR-0248).
    /// Default `127.0.0.1` (loopback only); anything else is deliberate
    /// plaintext exposure and is loudly warned about at startup. The
    /// value's grammar (round 4, F-4-7): a bare IPv4 or IPv6 literal or
    /// a hostname — plus the URL spelling of an IPv6 literal, `[::1]`,
    /// which the parse normalizes to the bare literal
    /// ([`normalize_host`]), so the bind, the loopback predicate, and
    /// every rendered URL see one spelling.
    pub host: String,
    /// `--http PORT`: bind the HTTP Query API v2 endpoint on
    /// `127.0.0.1:PORT`.
    #[cfg(feature = "http")]
    pub http_port: Option<u16>,
    /// `--mcp PORT|stdio`: the MCP transport — the streamable-HTTP
    /// listener on `--host:PORT`, or the foreground stdio transport.
    #[cfg(feature = "mcp")]
    pub mcp: Option<McpMode>,
    /// `--bolt PORT`: bind the Bolt server on `127.0.0.1:PORT`.
    #[cfg(feature = "bolt")]
    pub bolt_port: Option<u16>,
    /// `--auth USER:PASSWORD` (or `none`); `None` defers to
    /// `RELATE_AUTH` and then the generated token.
    pub auth: Option<String>,
    /// `--origin ORIGIN` (repeatable): the browser-Origin allowlist for
    /// the HTTP surface's guard and CORS echo — the grammar's typed
    /// values ([`OriginFlagValue`]: an exact origin URL or the
    /// wildcard), flowed from [`OriginFlagValue::parse`] through
    /// [`parse_origin`] (round 4, F-4-2).
    /// Empty = the built-in default (loopback plus the hosted
    /// `https://browser.neo4j.io` and `https://console.neo4j.io`).
    #[cfg(feature = "http")]
    pub origins: Vec<OriginFlagValue>,
    /// `--bolt-identity STRING`: the HELLO `server` agent string for the
    /// Bolt surface (ADR-0293). `None` defers to `RELATE_IDENTITY`
    /// and then the honest `Relate/<version>` default.
    #[cfg(feature = "bolt")]
    pub bolt_identity: Option<String>,
    /// `--max-connections N`. `None` reads `RELATE_MAX_CONNECTIONS`,
    /// then the non-zero process-wide default (ADR-0451). `Some(0)` is the
    /// explicit unlimited spelling (ADR-0333).
    pub max_connections: Option<u64>,
    /// `--query-timeout-secs N` (ADR-0692): the default statement budget of
    /// every served surface. `None` reads `RELATE_QUERY_TIMEOUT_SECS`, then
    /// the 30-second default; `Some(0)` disables the default.
    pub query_timeout_secs: Option<u64>,
    /// `--query-timeout-max-secs N` (ADR-0692): the ceiling over every
    /// statement budget, a request's included. `None` reads
    /// `RELATE_QUERY_TIMEOUT_MAX_SECS`, then no ceiling.
    pub query_timeout_max_secs: Option<u64>,
    /// `--ws-max-connections N` (ADR-0459): the opt-in WebSocket session
    /// cap. `None` reads `RELATE_WS_MAX_CONNECTIONS`, then unlimited
    /// (`0`) — the default, so bulk data-transfer deployments are not
    /// capped without asking. The process-wide `--max-connections` cap
    /// still bounds every accepted connection regardless.
    #[cfg(feature = "bolt")]
    pub ws_max_connections: Option<u64>,
    /// `--ws-allow-origin ORIGIN` (repeatable; ADR-0459): widen the
    /// WebSocket Origin default beyond loopback plus the hosted Neo4j
    /// Browser/Console. The grammar's typed values (an exact origin URL or
    /// the wildcard), parsed by the shared origin grammar. Empty = the
    /// auth-dependent default.
    #[cfg(feature = "bolt")]
    pub ws_allow_origins: Vec<OriginFlagValue>,
    /// `--header-deadline-secs N`: the absolute deadline for a complete
    /// HTTP/MCP request header block (ADR-0451). `None` reads
    /// `RELATE_HEADER_DEADLINE_SECS`, then the 10-second default;
    /// `Some(0)` disables the deadline.
    #[cfg(any(feature = "http", feature = "mcp"))]
    pub header_deadline_secs: Option<u64>,
    /// `--body-deadline-secs N`: the absolute deadline for a complete
    /// HTTP/MCP request body (ADR-0451). `None` reads
    /// `RELATE_BODY_DEADLINE_SECS`, then the 60-second default;
    /// `Some(0)` disables the deadline.
    #[cfg(any(feature = "http", feature = "mcp"))]
    pub body_deadline_secs: Option<u64>,
    /// `--max-rows N`: the MCP surface's row cap (ADR-0880). `None` reads
    /// `RELATE_MAX_ROWS`, then the 100-row default; `Some(0)` is unlimited.
    #[cfg(feature = "mcp")]
    pub max_rows: Option<u64>,
    /// `--max-output-bytes N`: the MCP surface's rendered-row byte budget
    /// (ADR-0880). `None` reads `RELATE_MAX_OUTPUT_BYTES`, then the 64 KiB
    /// default; `Some(0)` is unlimited.
    #[cfg(feature = "mcp")]
    pub max_output_bytes: Option<u64>,
    /// `--tools off|list|search`: how Ontology Graph Spec 2.0.0 tools are
    /// exposed on MCP (ADR-0912). `None` defaults to `list` when
    /// `ontology-tools` preview is enabled and `off` otherwise.
    #[cfg(feature = "mcp")]
    pub tools: Option<relate_mcp::OntologyToolsMode>,
    /// `--tx-idle-timeout-secs N`: how long an HTTP managed transaction
    /// may sit idle before the next registry operation expires it
    /// (ADR-0435 §4). `None` reads `RELATE_TX_IDLE_TIMEOUT_SECS`, then
    /// the 60-second default; `Some(0)` disables expiry.
    #[cfg(feature = "http")]
    pub tx_idle_timeout_secs: Option<u64>,
    /// `--max-open-transactions N`: the cap on open HTTP managed
    /// transactions (ADR-0435 §4). `None` reads
    /// `RELATE_MAX_OPEN_TRANSACTIONS`, then the 128 default;
    /// `Some(0)` is the explicit unlimited spelling.
    #[cfg(feature = "http")]
    pub max_open_transactions: Option<u64>,
    /// `--concurrent-logical-workspace-limit SIZE` (ADR-0452). A positive
    /// value turns admission on. `None` defers to
    /// `RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT`, then off. Same
    /// `SIZE` grammar and shared resolution as `--logical-graph-size-limit`.
    pub concurrent_logical_workspace_limit: Option<u64>,
    /// `--max-traversal-depth N` (LABS-610): the largest explicit traversal
    /// hop bound a served statement may ask for. `None` defers to
    /// `RELATE_MAX_TRAVERSAL_DEPTH`, then the engine default (500).
    /// Valid values are 1 through 10000.
    pub max_traversal_depth: Option<u32>,
    /// `--safe` / `--no-safe` (LABS-680, ADR-0477): the served store's
    /// opt-in safe mode. `None` defers to `RELATE_SAFE_MODE` (`1`/`0`),
    /// then off. Last flag wins.
    pub safe: Option<bool>,
    /// `--vortex-store` (ADR-0703): the experimental columnar property
    /// store's opt-in — `false` unless the flag was given; the parse arm
    /// exists only in `vortex-store` feature builds.
    pub vortex_store: bool,
    /// `--logical-graph-size-limit SIZE`: the served store's live graph + index cap,
    /// the storage flag the memory-shape loadtest's bolt cases pass
    /// (ADR-0390, the ADR-0368 follow-up). Same value grammar as the
    /// query path's flag; `None` defers to `RELATE_LOGICAL_GRAPH_SIZE_LIMIT`
    /// (the shared resolution, `flags::logical_graph_size_limit_from_env_checked`), then
    /// unlimited.
    pub logical_graph_size_limit: Option<u64>,
    /// `--expression-memory-limit SIZE`: the served store's per-allocation
    /// expression cap (ADR-0463). Unset defers to
    /// `RELATE_EXPRESSION_MEMORY_LIMIT`, then the engine default;
    /// `none`/`0` disables the cap.
    pub expression_memory_limit: Option<u64>,
    /// `--durability-mode MODE` (ADR-0470): the served store's commit
    /// durability policy (ADR-0077) — `full`, `everysecond`, or
    /// `snapshot`, the query session's value grammar. `None` defers to
    /// `RELATE_DURABILITY_MODE`, then the engine default (`full`) —
    /// the shared resolution (`flags::durability_mode_from_env_checked`),
    /// so serve and the query session cannot drift on the same store.
    pub durability_mode: Option<relate::DurabilityMode>,
    /// `--snapshot-format F` (ADR-0163, ADR-0834): the served store's
    /// snapshot format — the query session's value (flags.rs): a built-in
    /// codec name, or an installed codec extension's format, resolved at
    /// setup. `None` defers to the engine's own resolution
    /// (`RELATE_SNAPSHOT_FORMAT`, then the build default) and, for a
    /// folder store, to the codec its sidecar records.
    pub snapshot_format: Option<crate::flags::SnapshotFormat>,
    /// `--preview NAME[,NAME]` (ADR-0719): the typed preview opt-in —
    /// resolved once at parse time through the same grammar the query
    /// session's flag uses, so serve and the query session cannot drift
    /// on one store. Empty leaves the open's own union (the variable ∪
    /// the store's `relate.yaml`).
    pub preview: relate::ParsedPreview,
    /// The store's open mode, resolved from the post-verb access slot
    /// through `parse_error::resolve_access` (`None` = the no-flag
    /// `OpenMode::Writable` default) — with the one `--load` implication
    /// layered on it (LABS-903, ADR-0500): a `--load` whose target is
    /// `:memory:` opens as `OpenMode::Ephemeral`, the memory turn-into.
    /// The freshness grammar and the once-only policy live in
    /// parse_error's `Freshness` / `parse_access_sighting` /
    /// `set_access_once` (ADR-0480).
    pub access: relate::OpenMode,
    /// `--load SOURCE` (LABS-903, ADR-0500): the store-content source — a
    /// `.rl` path, a directory, or an `https` URL — resolved by the shared
    /// `crate::load` against `--database`'s target at setup: the memory
    /// turn-into for `:memory:`, a created-and-cloned store for a path
    /// target. `None` when not given. Parses in every serve build (the
    /// remote fetch fails closed without the `remote-database` feature).
    pub load: Option<String>,
}

impl ServeCmd {
    /// True when the command binds at least one listener surface — every
    /// surface except the mcp stdio transport: the fold over the compiled
    /// [`SURFACE_FLAGS`] rows' own `binds` predicates, the one derivation
    /// of the listener fact. The stdio-only inert-flag policy (through
    /// `ServeCmd::is_stdio_only`, an mcp-build method) and the any-surface
    /// fold ([`ServeCmd::has_surface`], the parse's nothing-to-serve
    /// validation, which extends this one with the stdio transport)
    /// consult it; never re-derive the fold at a use site. Compiled only
    /// beside a surface: the fold reads the compiled-surfaces table,
    /// which the bare `serve` bundle does not carry (LABS-638).
    #[cfg(feature = "surface")]
    pub(crate) fn has_listener(&self) -> bool {
        SURFACE_FLAGS.iter().any(|surface| (surface.binds)(self))
    }

    /// True when `--http` was given: the HTTP surface's one derivation,
    /// consulted by [`has_listener`] and by the unbound-surface flag policy
    /// ([`unbound::reject`]), never re-derived from
    /// `http_port` at a use site.
    #[cfg(feature = "http")]
    pub(crate) fn binds_http(&self) -> bool {
        self.http_port.is_some()
    }

    /// True when `--bolt` was given: the Bolt surface's one derivation,
    /// the sibling of [`binds_http`](Self::binds_http).
    #[cfg(feature = "bolt")]
    pub(crate) fn binds_bolt(&self) -> bool {
        self.bolt_port.is_some()
    }

    /// True when `--mcp PORT` was given: the MCP listener's one derivation,
    /// the sibling of [`binds_http`](Self::binds_http). `--mcp stdio` binds
    /// nothing, so it is not this fact.
    #[cfg(feature = "mcp")]
    pub(crate) fn binds_mcp_listener(&self) -> bool {
        matches!(self.mcp, Some(McpMode::Http(_)))
    }

    /// True when `--mcp` was given on either transport (`PORT` or `stdio`).
    #[cfg(feature = "mcp")]
    pub(crate) fn serves_mcp(&self) -> bool {
        self.mcp.is_some()
    }

    /// True when this run binds a listener with an HTTP request phase — the
    /// HTTP Query API or the MCP streamable-HTTP transport. The admission
    /// deadlines' binding fact (ADR-0451): `--mcp stdio` and a bolt-only run
    /// bind neither, however many surfaces are compiled in. The
    /// classification lives on the [`SurfaceFlag`] rows, so this folds the
    /// table instead of naming surface flags again. Compiled only where an
    /// HTTP-based deadline flag exists; a bolt-only build has no consumer.
    #[cfg(any(feature = "http", feature = "mcp"))]
    pub(crate) fn binds_http_based_listener(&self) -> bool {
        SURFACE_FLAGS
            .iter()
            .any(|surface| surface.http_header_phase && (surface.binds)(self))
    }

    /// True when the command serves any surface at all — the any-surface
    /// fold (round 8, F-8-1): [`has_listener`]'s listener half extended
    /// with [`serves_mcp`](Self::serves_mcp) (either MCP transport).
    /// The parse's nothing-to-serve validation consults it; never
    /// re-derive the fold at a use site.
    pub(crate) fn has_surface(&self) -> bool {
        #[cfg(feature = "mcp")]
        let serves_mcp = self.serves_mcp();
        #[cfg(not(feature = "mcp"))]
        let serves_mcp = false;
        // the listener half folds the compiled-surfaces table; a build
        // with no surface (which also has no stdio transport) serves
        // nothing, so the nothing-to-serve parse rejects every run
        #[cfg(feature = "surface")]
        let listener = self.has_listener();
        #[cfg(not(feature = "surface"))]
        let listener = false;
        listener || serves_mcp
    }

    /// True when the mcp stdio transport is selected — the foreground
    /// surface, the non-listener half of the surface fold. Compiled
    /// with the mcp feature only: without it no stdio transport
    /// exists, so neither the fact nor its consumers compile (round 3,
    /// F-3-7).
    #[cfg(feature = "mcp")]
    pub(crate) fn is_mcp_stdio(&self) -> bool {
        matches!(self.mcp, Some(McpMode::Stdio))
    }

    /// The stdio-only fact, derived exactly once: the mcp stdio transport
    /// AND no listener surface — such a run never touches the network, so
    /// setup stops at the open (round 2, F-2-6): the connection-cap
    /// resolution, the auth story, and the whole listener prologue never
    /// run. setup's `ReadyKind::StdioOnly` construction and run's stdio
    /// dispatch consult this method; the unbound-surface flag policy
    /// ([`unbound::reject`]) instead reads the more general
    /// no-listener fact. The `mcp`-stdio && no-listener conjunction is
    /// never hand-derived at a use site. Compiled with the mcp feature
    /// only: without it no stdio transport exists, so no serve can be
    /// stdio-only and neither this fact nor its consumers compile
    /// (round 3, F-3-7).
    #[cfg(feature = "mcp")]
    pub(crate) fn is_stdio_only(&self) -> bool {
        self.is_mcp_stdio() && !self.has_listener()
    }
}

/// Parse the argument tail after the `serve` verb. Usage errors map onto
/// the shared convention (`Error: ...`, the `serve` synopsis and hint;
/// exit 2) at the dispatch site.
pub(crate) fn parse_serve_args(rest: &[String]) -> Result<ServeCmd, ParseError> {
    let mut database = None;
    let mut host = None;
    #[cfg(feature = "http")]
    let mut http_port = None;
    #[cfg(feature = "http")]
    let mut origins = Vec::new();
    #[cfg(feature = "mcp")]
    let mut mcp = None;
    #[cfg(feature = "bolt")]
    let mut bolt_port = None;
    #[cfg(feature = "bolt")]
    let mut bolt_identity = None;
    let mut auth = None;
    let mut max_connections = None;
    let mut query_timeout_secs = None;
    let mut query_timeout_max_secs = None;
    #[cfg(feature = "bolt")]
    let mut ws_max_connections = None;
    #[cfg(feature = "bolt")]
    let mut ws_allow_origins = Vec::new();
    #[cfg(any(feature = "http", feature = "mcp"))]
    let mut header_deadline_secs = None;
    #[cfg(any(feature = "http", feature = "mcp"))]
    let mut body_deadline_secs = None;
    #[cfg(feature = "mcp")]
    let mut max_rows = None;
    #[cfg(feature = "mcp")]
    let mut max_output_bytes = None;
    #[cfg(feature = "mcp")]
    let mut tools = None;
    #[cfg(feature = "http")]
    let mut tx_idle_timeout_secs = None;
    #[cfg(feature = "http")]
    let mut max_open_transactions = None;
    let mut concurrent_logical_workspace_limit = None;
    let mut max_traversal_depth = None;
    let mut safe = None;
    // ADR-0703: mutated only by the feature-gated parse arm below, so the
    // binding is plain without the feature.
    #[cfg(feature = "vortex-store")]
    let mut vortex_store = false;
    #[cfg(not(feature = "vortex-store"))]
    let vortex_store = false;
    let mut logical_graph_size_limit = None;
    let mut expression_memory_limit = None;
    let mut durability_mode = None;
    let mut snapshot_format = None;
    let mut preview = crate::flags::PreviewFlag::default();
    // The access flag is a post-verb arm here, and the local `access`
    // slot parks through the shared helpers — `parse_access_sighting` and
    // `set_access_once` in parse_error.rs own the grammar and the
    // once-only policy (ADR-0480).
    let mut access: Option<relate::OpenMode> = None;
    // `--load` (LABS-903, ADR-0500) parks the same way: once-only, its
    // resolution is the shared `crate::load`'s, never re-derived here.
    let mut load: Option<String> = None;
    let mut args = rest.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-d" | "--database" => {
                // one `value_flag` call like every value flag (round 1,
                // F-1-4, round 2): the once-only park, the missing-value
                // error, and the pass-through parse are the helper's
                value_flag(
                    &mut database,
                    "--database",
                    &mut args,
                    "a path",
                    parse_string,
                )?;
            }
            token if is_access_sighting(token) => {
                let next = args.clone().next().map(String::as_str);
                let freshness = parse_access_sighting(token, next)?;
                set_access_once("serve", &mut access, freshness)?;
            }
            "--load" => {
                value_flag(
                    &mut load,
                    "--load",
                    &mut args,
                    "a store source (a .rl path, a directory, or an https URL)",
                    parse_string,
                )?;
            }
            "--host" => {
                value_flag(&mut host, "--host", &mut args, "a host or IP", parse_host)?;
            }
            #[cfg(feature = "http")]
            "--http" => {
                value_flag(&mut http_port, "--http", &mut args, "a port", parse_port)?;
            }
            #[cfg(feature = "mcp")]
            "--mcp" => {
                value_flag(&mut mcp, "--mcp", &mut args, "stdio or a port", parse_mcp)?;
            }
            #[cfg(feature = "bolt")]
            "--bolt" => {
                value_flag(&mut bolt_port, "--bolt", &mut args, "a port", parse_port)?;
            }
            "--auth" => {
                value_flag(
                    &mut auth,
                    "--auth",
                    &mut args,
                    "USER:PASSWORD or none",
                    parse_string,
                )?;
            }
            "--max-connections" => {
                value_flag(
                    &mut max_connections,
                    "--max-connections",
                    &mut args,
                    "a count",
                    parse_count,
                )?;
            }
            "--query-timeout-secs" => {
                value_flag(
                    &mut query_timeout_secs,
                    "--query-timeout-secs",
                    &mut args,
                    "a count of seconds",
                    parse_count,
                )?;
            }
            "--query-timeout-max-secs" => {
                value_flag(
                    &mut query_timeout_max_secs,
                    "--query-timeout-max-secs",
                    &mut args,
                    "a count of seconds",
                    parse_count,
                )?;
            }
            #[cfg(feature = "bolt")]
            "--ws-max-connections" => {
                value_flag(
                    &mut ws_max_connections,
                    "--ws-max-connections",
                    &mut args,
                    "a count",
                    parse_count,
                )?;
            }
            #[cfg(feature = "bolt")]
            "--ws-allow-origin" => {
                accumulating_flag(
                    &mut args,
                    "--ws-allow-origin",
                    ORIGIN_HINT,
                    parse_origin,
                    |origin| ws_allow_origins.push(origin),
                )?;
            }
            #[cfg(any(feature = "http", feature = "mcp"))]
            "--header-deadline-secs" => {
                value_flag(
                    &mut header_deadline_secs,
                    "--header-deadline-secs",
                    &mut args,
                    "a count of seconds",
                    parse_count,
                )?;
            }
            #[cfg(any(feature = "http", feature = "mcp"))]
            "--body-deadline-secs" => {
                value_flag(
                    &mut body_deadline_secs,
                    "--body-deadline-secs",
                    &mut args,
                    "a count of seconds",
                    parse_count,
                )?;
            }
            #[cfg(feature = "mcp")]
            "--max-rows" => {
                value_flag(
                    &mut max_rows,
                    "--max-rows",
                    &mut args,
                    "a row count (0 = unlimited)",
                    parse_count,
                )?;
            }
            #[cfg(feature = "mcp")]
            "--max-output-bytes" => {
                value_flag(
                    &mut max_output_bytes,
                    "--max-output-bytes",
                    &mut args,
                    "a byte count (0 = unlimited)",
                    parse_count,
                )?;
            }
            #[cfg(feature = "mcp")]
            "--tools" => {
                let expected =
                    format!("a value ({})", relate_mcp::OntologyToolsMode::names(" or "));
                value_flag(
                    &mut tools,
                    "--tools",
                    &mut args,
                    &expected,
                    parse_ontology_tools_mode,
                )?;
            }
            #[cfg(feature = "http")]
            "--tx-idle-timeout-secs" => {
                value_flag(
                    &mut tx_idle_timeout_secs,
                    "--tx-idle-timeout-secs",
                    &mut args,
                    "a count of seconds",
                    parse_count,
                )?;
            }
            #[cfg(feature = "http")]
            "--max-open-transactions" => {
                value_flag(
                    &mut max_open_transactions,
                    "--max-open-transactions",
                    &mut args,
                    "a count",
                    parse_count,
                )?;
            }
            "--concurrent-logical-workspace-limit" => {
                value_flag(
                    &mut concurrent_logical_workspace_limit,
                    "--concurrent-logical-workspace-limit",
                    &mut args,
                    "a size",
                    parse_size,
                )?;
            }
            "--max-traversal-depth" => {
                value_flag(
                    &mut max_traversal_depth,
                    "--max-traversal-depth",
                    &mut args,
                    &format!(
                        "a hop count (1 through {})",
                        relate::MAX_TRAVERSAL_DEPTH_CEILING
                    ),
                    parse_traversal_depth,
                )?;
            }
            "--expression-memory-limit" => {
                value_flag(
                    &mut expression_memory_limit,
                    "--expression-memory-limit",
                    &mut args,
                    "a size, or none",
                    parse_expression_size,
                )?;
            }
            "--safe" | "--no-safe" => {
                // LABS-680 (ADR-0477): value-less, last one wins.
                safe = Some(arg == "--safe");
            }
            #[cfg(feature = "vortex-store")]
            "--vortex-store" => {
                // ADR-0703: the experimental Vortex columnar property
                // store — value-less, no negation; the arm exists only in
                // feature builds (an unknown flag elsewhere).
                vortex_store = true;
            }
            "--logical-graph-size-limit" => {
                value_flag(
                    &mut logical_graph_size_limit,
                    "--logical-graph-size-limit",
                    &mut args,
                    "a size",
                    parse_size,
                )?;
            }
            "--durability-mode" => {
                value_flag(
                    &mut durability_mode,
                    "--durability-mode",
                    &mut args,
                    "a durability mode",
                    parse_durability_mode,
                )?;
            }
            "--snapshot-format" => {
                value_flag(
                    &mut snapshot_format,
                    "--snapshot-format",
                    &mut args,
                    &format!("a value ({})", crate::snapshot_codecs::codec_names(" or ")),
                    parse_snapshot_format,
                )?;
            }
            "--preview" => {
                preview.push(flag_value(
                    &mut args,
                    "--preview",
                    crate::parse_error::PREVIEW_HINT,
                )?);
            }
            #[cfg(feature = "bolt")]
            "--bolt-identity" => {
                value_flag(
                    &mut bolt_identity,
                    "--bolt-identity",
                    &mut args,
                    "an agent string",
                    parse_string,
                )?;
            }
            #[cfg(feature = "http")]
            "--origin" => {
                accumulating_flag(&mut args, "--origin", ORIGIN_HINT, parse_origin, |origin| {
                    origins.push(origin)
                })?;
            }
            other => {
                return Err(ParseError::unexpected("serve", other));
            }
        }
    }
    let database = match database {
        None if load.is_none() => return Err("serve requires --database".into()),
        database => crate::flags::resolve_db_target(database.as_deref()).to_string(),
    };
    // LABS-903 (ADR-0500): the `--load` static flag conflicts, refused at
    // parse time — the shared policy's one statement
    // (`crate::load::parse_conflict`, the query path's own conflict
    // check), so the two surfaces refuse identically before any I/O.
    if let Some(msg) = crate::load::parse_conflict(&database, load.is_some(), access) {
        return Err(msg.into());
    }
    // The access build with the one `--load` implication
    // (`crate::load::access_mode`, the one open-mode resolution — the
    // query path's `Flags::open_mode` its sibling caller): a memory
    // turn-into opens as the ephemeral mode whatever the access slot said.
    let access = crate::load::access_mode(&database, load.is_some(), access);
    let cmd = ServeCmd {
        database,
        host: host.unwrap_or_else(|| DEFAULT_HOST.to_string()),
        #[cfg(feature = "http")]
        http_port,
        #[cfg(feature = "mcp")]
        mcp,
        #[cfg(feature = "bolt")]
        bolt_port,
        auth,
        #[cfg(feature = "http")]
        origins,
        #[cfg(feature = "bolt")]
        bolt_identity,
        max_connections,
        query_timeout_secs,
        query_timeout_max_secs,
        #[cfg(feature = "bolt")]
        ws_max_connections,
        #[cfg(feature = "bolt")]
        ws_allow_origins,
        #[cfg(any(feature = "http", feature = "mcp"))]
        header_deadline_secs,
        #[cfg(any(feature = "http", feature = "mcp"))]
        body_deadline_secs,
        #[cfg(feature = "mcp")]
        max_rows,
        #[cfg(feature = "mcp")]
        max_output_bytes,
        #[cfg(feature = "mcp")]
        tools,
        #[cfg(feature = "http")]
        tx_idle_timeout_secs,
        #[cfg(feature = "http")]
        max_open_transactions,
        concurrent_logical_workspace_limit,
        max_traversal_depth,
        safe,
        vortex_store,
        logical_graph_size_limit,
        expression_memory_limit,
        durability_mode,
        snapshot_format,
        preview: preview.finish(),
        access,
        load,
    };
    // The parse's two cross-flag validations, on the built value through
    // its methods — the surface facts' one derivations. Nothing-to-serve
    // first: no surface at all ([`ServeCmd::has_surface`]) is nothing
    // to serve.
    if !cmd.has_surface() {
        return Err(format!("serve has nothing to serve: {}", nothing_to_serve_hint()).into());
    }
    // Then the unbound-surface flag policy ([`unbound::reject`],
    // the one statement of it): a flag whose surface this run does not serve
    // is rejected loudly rather than silently ignored — the stdio-only
    // rejection generalized to every serve (round 1, F-1-6). A serve-only
    // build has no surface, so there is nothing to reject.
    #[cfg(feature = "surface")]
    unbound::reject(&cmd)?;
    Ok(cmd)
}

/// One compiled surface flag's facts (round 3, F-3-2): its command-line
/// spelling, how the messages name the listener it binds, and the value it
/// takes in the "nothing to serve" hint. The row is the one place a
/// surface flag's specialness is stated — [`surface_hint`] and the tests
/// project from `flag`/`value_hint` in every build, and the mcp build's
/// inert-flag messages project from `listener_spelling`
/// ([`listener_flag_spellings`]) — no use site re-derives a fact with its
/// own `if flag == "--mcp"` conditional.
// Compiled only beside a surface (LABS-638): the bare `serve` bundle's
// vocabulary is empty and its nothing-to-serve message is authored, so
// neither the type nor the table exists there.
#[cfg(feature = "surface")]
pub(crate) struct SurfaceFlag {
    /// The flag's command-line spelling.
    pub flag: &'static str,
    /// How the inert-flag and unbound-value messages name the listener this
    /// flag binds: a port surface renders as itself with its value
    /// (`--http PORT`, `--mcp PORT`, `--bolt`); `--mcp` spells out its port
    /// form, disambiguating the stdio transport, which is not a listener.
    /// Compiled with the surfaces that render it into a message.
    #[cfg(any(feature = "http", feature = "mcp"))]
    pub listener_spelling: &'static str,
    /// The value the flag takes in the "nothing to serve" hint: a port
    /// for a listener; `--mcp` also takes the `stdio` keyword (LABS-381,
    /// ADR-0368), so its hint names both spellings.
    pub value_hint: &'static str,
    /// Whether this surface flag binds a listener on `cmd` — the row's own
    /// derivation, delegating to the surface's one predicate
    /// ([`ServeCmd::binds_http`] / [`ServeCmd::binds_bolt`] /
    /// [`ServeCmd::binds_mcp_listener`]). [`ServeCmd::has_listener`] folds
    /// these predicates, so the listener vocabulary lives in one table
    /// instead of a cfg-shadowed parallel fold.
    pub binds: fn(&ServeCmd) -> bool,
    /// Whether this listener reads an HTTP request header/body phase — the
    /// admission-deadline classification (ADR-0451). `--http` and the MCP
    /// listener are true; Bolt's handshake deadline is its own (ADR-0141).
    /// Both the "binds an HTTP-based listener" predicate and the deadline
    /// flags' unbound message derive from this column.
    #[cfg(any(feature = "http", feature = "mcp"))]
    pub http_header_phase: bool,
}

/// The surface flags compiled into this build — the one compiled-surfaces
/// fact, consulted at every use site: the "nothing to serve" hint renders
/// the entries and the tests' any-surface-flag helper returns from the
/// list. Each surface feature implies `serve`, but the bare `serve`
/// bundle (ADR-0232) is a serve with no surface flag at all — the
/// compile gate without a surface — so the list is empty there and the
/// surface-flag tests that depend on it are compiled out (see
/// [`any_surface_flag`]'s gating).
#[cfg(feature = "surface")]
pub(crate) const SURFACE_FLAGS: &[SurfaceFlag] = &[
    #[cfg(feature = "http")]
    SurfaceFlag {
        flag: "--http",
        #[cfg(any(feature = "http", feature = "mcp"))]
        listener_spelling: "--http PORT",
        value_hint: "PORT",
        binds: ServeCmd::binds_http,
        #[cfg(any(feature = "http", feature = "mcp"))]
        http_header_phase: true,
    },
    #[cfg(feature = "mcp")]
    SurfaceFlag {
        flag: "--mcp",
        #[cfg(any(feature = "http", feature = "mcp"))]
        listener_spelling: "--mcp PORT",
        value_hint: "PORT|stdio",
        binds: ServeCmd::binds_mcp_listener,
        #[cfg(any(feature = "http", feature = "mcp"))]
        http_header_phase: true,
    },
    #[cfg(feature = "bolt")]
    SurfaceFlag {
        flag: "--bolt",
        #[cfg(any(feature = "http", feature = "mcp"))]
        listener_spelling: "--bolt",
        value_hint: "PORT",
        binds: ServeCmd::binds_bolt,
        #[cfg(any(feature = "http", feature = "mcp"))]
        http_header_phase: false,
    },
];

/// The nothing-to-serve message's tail: the compiled vocabulary when
/// non-empty, else the authored no-surface text — data-driven, so no
/// feature combination can interpolate an empty list (not even the
/// out-of-contract `serve,surface` marker-alone build, whose table is
/// empty while the marker is on; LABS-638).
fn nothing_to_serve_hint() -> String {
    #[cfg(feature = "surface")]
    // clippy evaluates this per feature combination, where the table is
    // a known-size const; the guard exists for the out-of-contract
    // `serve,surface` build (marker on, table empty) that no single
    // combination's lint can see
    #[allow(clippy::const_is_empty)]
    if !SURFACE_FLAGS.is_empty() {
        return format!("pass {}", surface_hint());
    }
    "this build compiled no serve surface (enable the http, mcp, or bolt feature)".to_string()
}

/// The "nothing to serve" hint, naming exactly the surface flags compiled
/// into this build, each with the value it takes. Compiled only beside a
/// surface: the bare `serve` bundle has an empty vocabulary, and its
/// nothing-to-serve message is authored, not interpolated (LABS-638).
#[cfg(feature = "surface")]
pub(crate) fn surface_hint() -> String {
    SURFACE_FLAGS
        .iter()
        .map(|surface| format!("{} {}", surface.flag, surface.value_hint))
        .collect::<Vec<_>>()
        .join(" and/or ")
}

/// The surface flag of whichever surface this build compiled in, for
/// tests that need any one surface flag: the first entry of the one
/// compiled-surfaces list ([`SURFACE_FLAGS`]) — the canonical answer,
/// shared by this module's tests, the flags tests, and the serve_cmd
/// tests. Compiled only beside a surface (the same gating `mod unbound`
/// carries): the bare `serve` bundle (ADR-0232) has no surface flag, so
/// the helper and every test that needs one are absent from that
/// bundle rather than skipping at runtime.
#[cfg(all(test, feature = "surface"))]
pub(crate) fn any_surface_flag() -> &'static str {
    SURFACE_FLAGS
        .first()
        .expect("the cfg gate compiles a surface flag")
        .flag
}

/// The flag of an HTTP-based surface — the `http_header_phase` row,
/// `--http` or `--mcp` — for tests that need a listener with request
/// phases: selected by the table's own classification, not by table
/// order (the same field cfg gates this helper's compilation).
#[cfg(all(test, any(feature = "http", feature = "mcp")))]
pub(crate) fn http_based_surface_flag() -> &'static str {
    SURFACE_FLAGS
        .iter()
        .find(|surface| surface.http_header_phase)
        .expect("the cfg gate compiles an HTTP-based surface")
        .flag
}

/// The origin flags' value hint, one spelling for both.
#[cfg(any(feature = "http", feature = "bolt"))]
const ORIGIN_HINT: &str = "an origin URL or *";

/// The accumulating flags' one parse-and-fold — the sibling of
/// [`value_flag`] for a flag that may repeat by design (`--origin`,
/// `--ws-allow-origin`): take the flag's value, parse it with
/// the grammar the caller names, and hand it to `fold`.
#[cfg(any(feature = "http", feature = "bolt"))]
fn accumulating_flag<'a, T>(
    args: &mut impl Iterator<Item = &'a String>,
    flag: &str,
    value_hint: &str,
    parse: fn(&str, &str) -> Result<T, ParseError>,
    fold: impl FnOnce(T),
) -> Result<(), ParseError> {
    let value = flag_value(args, flag, value_hint)?;
    fold(parse(flag, value)?);
    Ok(())
}

/// The value-taking flags' one parse-and-set, generic over the slot type:
/// take the flag's value, parse it with the grammar the caller names
/// ([`parse_count`], [`parse_size`], [`parse_port`], …), and park it through
/// the once-only policy.
fn value_flag<'a, T>(
    slot: &mut Option<T>,
    flag: &str,
    args: &mut impl Iterator<Item = &'a String>,
    value_hint: &str,
    parse: fn(&str, &str) -> Result<T, ParseError>,
) -> Result<(), ParseError> {
    let value = flag_value(args, flag, value_hint)?;
    set_once("serve", slot, flag, parse(flag, value)?)
}

// The once-only policy for `serve`'s flags is parse_error's one
// `set_once` (LABS-465's canonical helper, reached from here since
// LABS-638) and, for the one access flag, `access_once` (ADR-0480 §4):
// a repeat is a usage error, value-taking flags park their value in the
// slot — no local copy of either policy.

// serve_args's tests live in `tests/` (the skill_cmd dir-module pattern),
// split by policy into grammar and unbound-flag submodules so each file stays
// under the repo's 1k-line budget.
#[cfg(test)]
mod tests;
