//! MCP surface startup for `relate serve`: pre-open `--tools` preflight,
//! post-auth role construction (`McpRole`), pre-spawn server construction, and
//! MCP server config assembly (ADR-0232, ADR-0368, ADR-0912). The bound-listener
//! value (`McpSurface`) and spawner (`spawn_mcp`) live beside the HTTP and Bolt
//! spawners in [`super::spawn`].

use std::net::TcpListener;
use std::sync::Arc;

use super::spawn::McpSurface;
use super::{bind as bind_listener, or_report, or_report_as, Admission};
use crate::serve_args::{McpMode, ServeCmd};

/// Bound transport for an active `--mcp` flag (`Option<BoundMcp>` represents
/// absence beside the HTTP and Bolt `Option` surfaces, so `role` matches one
/// value with no wildcard arms).
pub(super) enum BoundMcp {
    Listener { port: u16, listener: TcpListener },
    Stdio,
}

/// Bind an active [`McpMode`] into its [`BoundMcp`] transport.
pub(super) fn bind(mode: McpMode, host: &str) -> Result<BoundMcp, i32> {
    match mode {
        McpMode::Http(port) => {
            let (port, listener) = bind_listener("--mcp", host, port)?;
            Ok(BoundMcp::Listener { port, listener })
        }
        McpMode::Stdio => Ok(BoundMcp::Stdio),
    }
}

/// MCP-specific startup knobs resolved outside the listener-shared [`Admission`]
/// struct: the ADR-0880 result cap and the resolved ADR-0912 `--tools` mode.
#[derive(Clone, Copy)]
pub(super) struct McpOptions {
    pub(super) result_cap: relate_mcp::ResultCap,
    pub(super) ontology_tools: relate_mcp::OntologyToolsMode,
}

/// The MCP role of one serve run (round 1, F-1-5): the three states the
/// `--mcp` fold can produce, each carrying its pre-validated
/// [`relate_mcp::McpServer`] built in `setup` before any surface spawns.
pub(super) enum McpRole {
    /// No `--mcp` flag: this run serves no MCP surface.
    Absent,
    /// `--mcp PORT`: the streamable-HTTP listener, bound in setup (boxed so
    /// `McpRole` and `ReadyKind` stay compact beside unit variants).
    Listener(Box<McpSurface>),
    /// `--mcp stdio`: the foreground stdio transport, run on the main
    /// thread after every listener (LABS-381, ADR-0368).
    StdioForeground(Box<relate_mcp::McpServer>),
}

/// Project a bound MCP transport into the pre-validated [`McpRole`] during
/// `setup` so every config refusal precedes every listener spawn.
pub(super) fn role(
    bound: Option<BoundMcp>,
    db: &Arc<relate::Database>,
    host: &str,
    auth: &relate_auth::AuthConfig,
    admission: &Admission,
    options: McpOptions,
) -> Result<McpRole, i32> {
    match bound {
        Some(BoundMcp::Listener { port, listener }) => {
            let server = build_mcp_server(
                db,
                relate_mcp::Transport::Http {
                    host: host.to_owned(),
                    port,
                },
                auth,
                admission,
                options,
            )?;
            Ok(McpRole::Listener(Box::new(McpSurface {
                port,
                listener,
                server,
            })))
        }
        Some(BoundMcp::Stdio) => Ok(McpRole::StdioForeground(Box::new(build_stdio_server(
            db, admission, options,
        )?))),
        None => Ok(McpRole::Absent),
    }
}

/// Build and validate the foreground MCP stdio server during `setup` — the one
/// `Transport::Stdio` + `AuthConfig::None` construction shared by stdio-only
/// and mixed listener+stdio serves.
pub(super) fn build_stdio_server(
    db: &Arc<relate::Database>,
    admission: &Admission,
    options: McpOptions,
) -> Result<relate_mcp::McpServer, i32> {
    build_mcp_server(
        db,
        relate_mcp::Transport::Stdio,
        &relate_auth::AuthConfig::None,
        admission,
        options,
    )
}

fn build_mcp_server(
    db: &Arc<relate::Database>,
    transport: relate_mcp::Transport,
    auth: &relate_auth::AuthConfig,
    admission: &Admission,
    options: McpOptions,
) -> Result<relate_mcp::McpServer, i32> {
    let config = mcp_config(db, transport, auth, admission, options);
    or_report(relate_mcp::McpServer::new_shared(Arc::clone(db), config))
}

/// Resolve `--tools` against `preview` under `serve`'s exit-2 usage refusal
/// policy — the single error-formatting and exit-code home shared by preflight
/// and post-open resolution.
pub(super) fn resolve_tools_mode(
    preview: relate::PreviewFeatures,
    tools: Option<relate_mcp::OntologyToolsMode>,
) -> Result<relate_mcp::OntologyToolsMode, i32> {
    or_report_as(
        2,
        relate_mcp::resolve_ontology_tools_mode(preview, tools).map_err(|err| {
            let feature = relate::PreviewFeature::OntologyTools.kebab_name();
            format!(
                "serve: --tools {} requires the '{feature}' preview feature \
                 (set RELATE_PREVIEW={feature}, pass --preview {feature}, \
                 or enable it in relate.yaml)",
                err.mode
            )
        }),
    )
}

/// Fail closed on an explicit `--tools` flag before `load::resolve` /
/// `Database::open_with` using the engine's canonical pre-open preview
/// resolution (`RELATE_PREVIEW`, `options.preview`, and any directory-store
/// `relate.yaml`). When `--load` is passed, peeks the load source URI instead
/// of the destination so a directory source without `ontology-tools` fails
/// before copying while `.rl` bundles and remote URLs defer to the post-open
/// union.
pub(super) fn preflight_tools_flag(
    cmd: &ServeCmd,
    options: &relate::OpenOptions,
) -> Result<(), i32> {
    let source_uri = crate::load::source_uri(&cmd.database, cmd.load.as_deref());
    let Some(preview) = or_report(relate::preflight_preview_features(source_uri, options))? else {
        return Ok(());
    };
    resolve_tools_mode(preview, cmd.tools)?;
    Ok(())
}

/// The MCP surface's config from the opened handle (ADR-0306 §3): the
/// surface advertises the handle's mode — `read_only` follows
/// `Database::is_read_only`, so `write_cypher` is listed exactly when the
/// store accepts writes (an always-failing tool would be a dead end for
/// hosts that auto-approve `readOnlyHint` tools). `admission` supplies the
/// shared connection cap, statement timeout, and ADR-0451 HTTP admission
/// deadlines; `options` carries MCP's own result cap and `--tools` mode.
pub(super) fn mcp_config(
    db: &relate::Database,
    transport: relate_mcp::Transport,
    auth: &relate_auth::AuthConfig,
    admission: &Admission,
    options: McpOptions,
) -> relate_mcp::McpServerConfig {
    relate_mcp::McpServerConfig {
        transport,
        auth: auth.clone(),
        read_only: db.is_read_only(),
        connection_cap: Some(Arc::clone(&admission.connection_cap)),
        header_deadline: admission.header_deadline,
        body_deadline: admission.body_deadline,
        statement_timeout: admission.statement_timeout,
        result_cap: options.result_cap,
        ontology_tools: Some(options.ontology_tools),
        ..Default::default()
    }
}
