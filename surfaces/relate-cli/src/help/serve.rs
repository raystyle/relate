//! The `serve` command help page (ADR-0232): the shared synopsis plus the
//! surface flags compiled into this build.

use std::borrow::Cow;

/// One `serve` help segment: its synopsis segment, the suggestion flags it
/// contributes, and its help rows — stated once per group, so `serve_usage`,
/// `serve_flags`, and `serve_help` all render from one descriptor table
/// (LABS-405).
#[derive(Clone)]
struct ServeSegment {
    /// The synopsis segment(s) this group adds.
    usage: &'static str,
    /// The flags this group contributes to the suggestion list.
    flags: &'static [&'static str],
    /// The help-row block, ending without a newline — `serve_help` owns
    /// the separators.
    rows: Cow<'static, str>,
}

/// The `--snapshot-format` row's codec-extension lines (ADR-0834), present
/// exactly when the build resolves codec formats — the query page's
/// `SNAPSHOT_FORMAT_LINES` precedent.
#[cfg(feature = "extensions")]
const SERVE_CODEC_LINES: &str = ".
                       F may also be an installed codec extension's
                       format: the folder's files serve as a live store;
                       a folder store serves with its recorded codec
                       without F";
#[cfg(not(feature = "extensions"))]
const SERVE_CODEC_LINES: &str = "";

#[cfg(feature = "http")]
const HTTP: ServeSegment = ServeSegment {
    usage: " [--http PORT] [--origin ORIGIN]",
    flags: &[
        "--http",
        "--origin",
        "--tx-idle-timeout-secs",
        "--max-open-transactions",
    ],
    rows: Cow::Borrowed(
        "  --http PORT    HTTP Query API v2 endpoint (POST /db/<name>/query/v2; plus the
                       public GET / discovery document) on --host:PORT
  --origin ORIGIN  Allow a browser Origin on the HTTP surface (repeatable;
                   an exact URL or * for any). Default: loopback origins plus
                   https://browser.neo4j.io and https://console.neo4j.io.
                   Naming an origin only admits that page: serve has no TLS,
                   and the hosted pages connect over https / bolt+s://, so
                   they need a TLS-terminating proxy in front of serve
  --tx-idle-timeout-secs N
                   Expire an HTTP managed transaction after N seconds idle; the
                   next registry operation sweeps it. Default:
                   RELATE_TX_IDLE_TIMEOUT_SECS, else 60. 0 disables expiry
  --max-open-transactions N
                   Cap on open HTTP managed transactions. Over cap
                   is a typed 429 naming this flag. Default:
                   RELATE_MAX_OPEN_TRANSACTIONS, else 128. 0 is unlimited",
    ),
};

#[cfg(feature = "mcp")]
const MCP: ServeSegment = ServeSegment {
    usage: " [--mcp PORT|stdio] [--tools off|list|search]",
    flags: &["--mcp", "--tools"],
    rows: Cow::Borrowed(
        "  --mcp PORT|stdio
                   MCP server: PORT serves the streamable HTTP transport
                   on --host:PORT; the `stdio` keyword serves the stdio
                   transport in the foreground (newline-delimited JSON-RPC
                   on stdin/stdout, for MCP hosts) until the host closes
                   stdin — no auth challenge
  --tools off|list|search
                   How Ontology Graph Spec 2.0.0 tools are exposed on MCP
                   (requires the `ontology-tools` preview opt-in for list/search):
                   `off` hides ontology tools; `list` (default when the
                   `ontology-tools` preview is on) projects every catalog tool
                   into tools/list; `search` exposes progressive discovery via
                   search_tools, run_read_tool, and run_write_tool. Needs --mcp",
    ),
};

/// The one statement of why a Bolt deployment sets `--bolt-identity`: the
/// official Java and Python drivers validate the HELLO `server` agent. A
/// macro so `concat!` can splice the same literal into the help row and the
/// `agent-context serve` example comment, which therefore cannot drift.
#[cfg(feature = "bolt")]
macro_rules! bolt_driver_note {
    () => {
        "the official Java and Python drivers reject a server agent not starting with `Neo4j/` (default Relate/<version>)"
    };
}

/// The `serve` page's examples (the help page and `agent-context serve`
/// both print this slice): the HTTP + MCP one, plus — in a Bolt build — the
/// identity-shim one, its comment carrying [`bolt_driver_note`].
pub(super) const EXAMPLES: &[crate::examples::Example] = &[
    (
        "Serve the HTTP Query API and MCP on one store",
        "relate serve --database ./mydata --http 7474 --mcp 8000",
    ),
    #[cfg(feature = "bolt")]
    (
        concat!("Serve Bolt: ", bolt_driver_note!()),
        "relate serve --database ./mydata --bolt 7687 --bolt-identity Neo4j/5.26.0",
    ),
];

#[cfg(feature = "bolt")]
const BOLT: ServeSegment = ServeSegment {
    usage: " [--bolt PORT [--bolt-identity STRING] [--ws-allow-origin ORIGIN] [--ws-max-connections N]]",
    flags: &[
        "--bolt",
        "--bolt-identity",
        "--ws-allow-origin",
        "--ws-max-connections",
    ],
    rows: Cow::Borrowed(concat!("  --bolt PORT    Bolt server (Bolt + Bolt-over-WebSocket) on --host:PORT.
                   WebSocket Origins default to loopback (any port) plus the
                   hosted Neo4j Browser and Neo4j Console; another Origin
                   needs --ws-allow-origin
  --ws-allow-origin ORIGIN
                   Allow this Origin on Bolt-over-WebSocket upgrades
                   (repeatable; an exact http(s) URL or * for any). Overrides
                   the default: loopback plus https://browser.neo4j.io and
                   https://console.neo4j.io with auth on, loopback only with
                   --auth none. An allowed Origin is not a working path: serve
                   speaks plain ws:// (no TLS), so the https-only hosted pages
                   need a TLS-terminating proxy in front of serve
  --bolt-identity STRING
                   HELLO `server` agent string for the Bolt surface.
                   Default: RELATE_IDENTITY, else
                   Relate/<version>. Sent verbatim — a Neo4j-shaped
                   value (Neo4j/5.26.0) admits strict tooling like
                   cypher-shell without claiming feature parity. Needed
                   because ", bolt_driver_note!(), "
  --ws-max-connections N
                   Opt-in cap on concurrent WebSocket sessions.
                   Default: RELATE_WS_MAX_CONNECTIONS, else unlimited —
                   bulk data transfers legitimately run many sessions. The
                   process-wide --max-connections cap still applies")),
};

/// The surfaces compiled into this build, in help order.
const SURFACES: &[ServeSegment] = &[
    #[cfg(feature = "http")]
    HTTP,
    #[cfg(feature = "mcp")]
    MCP,
    #[cfg(feature = "bolt")]
    BOLT,
];

fn base_segment() -> ServeSegment {
    ServeSegment {
        usage: " [--database PATH] [--host HOST]",
        flags: &["--database", "--host"],
        rows: Cow::Owned(format!(
            "  -d, --database PATH  The store to serve (directory, .rl bundle, or :memory:)
  --host HOST    Bind host for every served surface. Default
                       {} (loopback only). Any other host deliberately
                       exposes the PLAINTEXT surfaces to the network — serve
                       has no TLS — and a loud WARNING prints at startup",
            crate::serve_args::DEFAULT_HOST
        )),
    }
}

/// The build-independent segments in help order. Built per call because the
/// deadline rows interpolate their defaults from the enforced constants;
/// the access flag is one group — the segment renders the once-only policy
/// once (ADR-0480: one flag, `--read-only[=snapshot|live]`).
fn common_segments() -> Vec<ServeSegment> {
    let mut segments = Vec::new();
    segments.push(ServeSegment {
        usage: " [--read-only[=FRESHNESS]]",
        flags: &["--read-only"],
        rows: Cow::Borrowed(
            "  --read-only[=FRESHNESS]  Open the existing store read-only:
                   no writer lease, never creates it; every
                   write fails. FRESHNESS is snapshot (default: a frozen
                   snapshot at open) or live: tail the WAL and
                   follow the writer's commits; refuses .rl, :memory:, and
                   unbootstrapped vaults. Attach the value; once per run",
        ),
    });
    segments.push(ServeSegment {
        usage: " [--load SOURCE]",
        flags: &["--load"],
        rows: Cow::Borrowed(
            "  --load SOURCE   Load the served store's content from SOURCE — a
                   .rl bundle, a store directory, or an https URL — into
                   --database. A :memory:
                   target (the default) turns the source into the
                   in-memory store: read-only, nothing held open or
                   locked, a fetched copy released after the load. A path
                   target creates the store there (the path must not
                   exist) and opens it writable by default",
        ),
    });
    segments.push(ServeSegment {
        usage: " [--auth USER:PASSWORD]",
        flags: &["--auth"],
        rows: Cow::Borrowed(
            "  --auth USER:PASSWORD  Basic-auth credential shared by every served
                       surface; `none` disables auth. Default:
                       RELATE_AUTH, else a generated token printed at
                       startup (persisted as <dir>.auth-token, 0600)",
        ),
    });
    segments.push(ServeSegment {
        usage: "",
        flags: &["--max-connections"],
        rows: Cow::Owned(format!(
            "  --max-connections N  Process-wide session cap shared by every surface.
                       Over cap is accept-then-close. Default:
                       RELATE_MAX_CONNECTIONS, else {}",
            relate_serve::DEFAULT_MAX_CONNECTIONS
        )),
    });
    segments.push(ServeSegment {
        usage: "",
        flags: &["--query-timeout-secs", "--query-timeout-max-secs"],
        rows: Cow::Owned(format!(
            "  --query-timeout-secs N
                   Default statement budget on every surface (Bolt, HTTP,
                   MCP): a statement running longer is cancelled and fails
                   with a timeout. A request's own value (Bolt tx_timeout,
                   HTTP maxExecutionTime) replaces it. Default:
                   RELATE_QUERY_TIMEOUT_SECS, else {}. 0 disables the default
  --query-timeout-max-secs N
                   Ceiling over every statement budget, a request's
                   included. Default: RELATE_QUERY_TIMEOUT_MAX_SECS, else
                   0 (no ceiling)",
            relate::DEFAULT_STATEMENT_TIMEOUT_SECS
        )),
    });
    // The HTTP/MCP-only admission deadlines: neither has a meaning for
    // Bolt's handshake (ADR-0141 owns that bar), so the rows compile with
    // the surfaces that read them.
    #[cfg(any(feature = "http", feature = "mcp"))]
    segments.push(ServeSegment {
        usage: "",
        flags: &["--header-deadline-secs", "--body-deadline-secs"],
        rows: Cow::Owned(format!(
            "  --header-deadline-secs N
                   Absolute deadline for a complete HTTP/MCP request header
                   block. Trickled headers are dropped at the
                   deadline. Default: RELATE_HEADER_DEADLINE_SECS, else {}. 0 disables the deadline
  --body-deadline-secs N
                   Absolute deadline for a complete HTTP/MCP request body.
                   Trickled bodies are dropped at the deadline.
                   Default: RELATE_BODY_DEADLINE_SECS, else {}. 0 disables the deadline",
            relate_serve::DEFAULT_HEADER_DEADLINE.as_secs(),
            relate_serve::DEFAULT_BODY_DEADLINE.as_secs()
        )),
    });
    // The MCP tools' result cap (ADR-0880): meaningful only beside the MCP
    // surface, so the row compiles with it.
    #[cfg(feature = "mcp")]
    segments.push(ServeSegment {
        usage: " [--max-rows N] [--max-output-bytes N]",
        flags: &["--max-rows", "--max-output-bytes"],
        rows: Cow::Owned(format!(
            "  --max-rows N     MCP tools return at most N rows per statement (the
                   cut is marked truncated, with a rowCap record).
                   Default: RELATE_MAX_ROWS, else {}. 0 lifts the bound.
                   Needs --mcp
  --max-output-bytes N
                   MCP tools return at most N bytes of rendered rows.
                   Default: RELATE_MAX_OUTPUT_BYTES, else {}. 0 lifts
                   the bound. Needs --mcp",
            relate_mcp::DEFAULT_MAX_ROWS,
            relate_mcp::DEFAULT_MAX_BYTES
        )),
    });
    segments.push(ServeSegment {
        usage: " [--concurrent-logical-workspace-limit SIZE]",
        flags: &["--concurrent-logical-workspace-limit"],
        rows: Cow::Borrowed(
            "  --concurrent-logical-workspace-limit SIZE
                       Admit queries against a shared logical-workspace
                       pool (bytes or mb/mib/gb/gib). A positive
                       value turns admission on. Omit, or an unset
                       RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT, leaves
                       it off. 0 is rejected. Same resolution as the query
                       session's flag",
        ),
    });
    segments.push(ServeSegment {
        usage: " [--max-traversal-depth N]",
        flags: &["--max-traversal-depth"],
        // The bounds render from the engine's own constants — the row can
        // never drift from the admission limit it documents.
        rows: Cow::Owned(format!(
            "  --max-traversal-depth N
                       Largest explicit traversal hop bound a served
                       statement may ask for (1 through {}). Default:
                       RELATE_MAX_TRAVERSAL_DEPTH, else {}. An *1..N or
                       {{1,N}} bound above it fails at admission with
                       TraversalDepthExceeded",
            relate::MAX_TRAVERSAL_DEPTH_CEILING,
            relate::MAX_TRAVERSAL_DEPTH
        )),
    });
    segments.push(ServeSegment {
        usage: " [--expression-memory-limit SIZE]",
        flags: &["--expression-memory-limit"],
        rows: Cow::Owned(format!(
            "  --expression-memory-limit SIZE
                       Per-value expression build cap for the served store
                       (bytes, mb/mib/gb/gib, or none). Default:
                       {} MiB, or raise/lower it here; none disables the
                       cap for known bulk pipelines",
            relate::EXPRESSION_BUDGET_BYTES >> 20
        )),
    });
    segments.push(ServeSegment {
        usage: " [--safe | --no-safe]",
        flags: &["--safe", "--no-safe"],
        rows: Cow::Borrowed(
            "  --safe, --no-safe
                       Refuse agent-typical dangerous statement shapes on
                       the served store. Default:
                       RELATE_SAFE_MODE=1/0, else off. --no-safe
                       negates an enabled environment default",
        ),
    });
    #[cfg(feature = "vortex-store")]
    segments.push(ServeSegment {
        usage: " [--vortex-store]",
        flags: &["--vortex-store"],
        rows: Cow::Borrowed(
            "  --vortex-store
                       Attach the experimental Vortex columnar property
                       store at the serve open: every
                       served surface reads through it, answers and the
                       dialect unchanged. Needs the vortex-store build
                       feature; the same opt-in is
                       RELATE_PREVIEW=vortex-store",
        ),
    });
    segments.push(ServeSegment {
        usage: " [--logical-graph-size-limit SIZE]",
        flags: &["--logical-graph-size-limit"],
        rows: Cow::Borrowed(
            "  --logical-graph-size-limit SIZE
                       Live graph + index cap for the served store (bytes
                       or mb/mib/gb/gib). Default:
                       RELATE_LOGICAL_GRAPH_SIZE_LIMIT, else unlimited —
                       the same resolution as the query session's flag",
        ),
    });
    segments.push(ServeSegment {
        usage: " [--durability-mode MODE]",
        flags: &["--durability-mode"],
        // The default renders from the engine's own `Default`, so the
        // help cannot drift from the resolution it documents.
        rows: Cow::Owned(format!(
            "  --durability-mode MODE
                       Commit durability policy for the served store:
                       full, everysecond, or snapshot. Default:
                       RELATE_DURABILITY_MODE, else {} — the same
                       resolution as the query session's flag",
            relate::DurabilityMode::default()
        )),
    });
    // The values render from the one vocabulary module (the parser's
    // own), so the help cannot drift from what the parser accepts.
    segments.push(ServeSegment {
        usage: " [--snapshot-format F]",
        flags: &["--snapshot-format"],
        rows: Cow::Owned(format!(
            "  --snapshot-format F
                       Snapshot format for the served store ({f}).
                       Default: RELATE_SNAPSHOT_FORMAT (a codec name), else
                       the build default — the same grammar as the query
                       session's flag{codecs}",
            f = crate::snapshot_codecs::codec_names("|"),
            codecs = SERVE_CODEC_LINES,
        )),
    });
    segments.push(ServeSegment {
        usage: " [--preview NAME[,NAME]]",
        flags: &["--preview"],
        rows: Cow::Borrowed(
            "  --preview NAME[,NAME]
                       Preview feature opt-in for the served store's
                       clients — the same grammar as the query session's
                       flag and RELATE_PREVIEW; additive with both and
                       the store's relate.yaml preview list",
        ),
    });
    segments
}

fn serve_segments() -> Vec<ServeSegment> {
    let mut segments = Vec::new();
    segments.push(base_segment());
    segments.extend(SURFACES.iter().cloned());
    segments.extend(common_segments());
    segments
}

fn render_usage(segments: &[ServeSegment]) -> String {
    let mut usage = String::from("Usage: relate serve");
    for segment in segments {
        usage.push_str(segment.usage);
    }
    usage
}

/// The `serve` synopsis, shared by its help page and its usage errors,
/// rendered from the surface table plus the build-independent segments.
pub(super) fn serve_usage() -> String {
    render_usage(&serve_segments())
}

/// Flags the `serve` command accepts for suggestions: the base pair, the
/// surface flags compiled into this build, and every common segment's flags
/// — the access pair and `--auth` (ADR-0232, ADR-0306; accepted in every
/// serve build, so not per-surface gated), `--max-connections` (ADR-0333),
/// the admission deadlines (ADR-0451, compiled with the HTTP-based
/// surfaces), `--concurrent-logical-workspace-limit` (ADR-0452),
/// `--max-traversal-depth` (LABS-610), `--safe`/`--no-safe` (LABS-680),
/// `--logical-graph-size-limit` (ADR-0390), `--durability-mode`
/// (ADR-0470), and `--preview` (ADR-0719). Plainly built per call — the
/// spec's `flags` field is a `Cow` for exactly this (as `usage` already
/// is).
pub(super) fn serve_flags() -> Vec<&'static str> {
    serve_segments()
        .iter()
        .flat_map(|segment| segment.flags.iter().copied())
        .collect()
}

pub(super) fn serve_help() -> String {
    let segments = serve_segments();
    let mut rows = String::new();
    for segment in &segments {
        rows.push_str(&segment.rows);
        rows.push('\n');
    }
    let usage = render_usage(&segments);
    format!(
        "{usage}

serve hosts Relate's network surfaces on one open database until
SIGINT/SIGTERM. At least one surface flag is required; ports
have no defaults, and a taken port is a startup error.
{rows}",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::help::{command_help, HelpScope, HelpTopic};

    /// The official-driver note is one source: the `--bolt-identity` help
    /// row and the Bolt example's comment (what `agent-context serve`
    /// prints) both carry it, and the example is the shimmed invocation.
    #[cfg(feature = "bolt")]
    #[test]
    fn the_bolt_driver_note_is_in_the_help_row_and_the_agent_context_example() {
        let note = bolt_driver_note!();
        assert!(command_help(HelpTopic::Serve).contains(note));
        let (comment, command) = EXAMPLES
            .iter()
            .find(|(_, command)| command.contains("--bolt-identity"))
            .expect("a Bolt build lists the identity example");
        assert!(comment.contains(note), "{comment}");
        assert_eq!(
            *command,
            "relate serve --database ./mydata --bolt 7687 --bolt-identity Neo4j/5.26.0"
        );
        let spec = crate::help::find_command("serve").expect("serve is compiled in");
        assert_eq!(spec.examples, EXAMPLES);
    }

    #[test]
    fn serve_help_lists_the_shared_synopsis_and_its_flags() {
        let help = command_help(HelpTopic::Serve);
        crate::help::assert_single_usage(&help, &serve_usage());
        for present in [
            "--database PATH",
            "--auth USER:PASSWORD",
            "At least one surface flag is required",
            "SIGINT",
        ] {
            assert!(help.contains(present), "{present:?} missing:\n{help}");
        }
        // Surface membership is pinned constructionally, from the table the
        // file owns: every compiled-in surface's segment and rows appear.
        for surface in SURFACES {
            assert!(
                help.contains(surface.usage),
                "{} missing:\n{help}",
                surface.usage
            );
            assert!(
                help.contains(surface.rows.as_ref()),
                "rows missing:\n{help}"
            );
        }
        #[cfg(not(feature = "http"))]
        assert!(!help.contains("--http PORT"));
        assert_eq!(
            HelpScope::Command(HelpTopic::Serve).hint(),
            "Run 'relate serve --help' for more information."
        );
        // Every suggested flag appears in the help.
        for flag in serve_flags() {
            assert!(help.contains(flag), "{flag:?} missing:\n{help}");
        }
    }

    /// The HTTP rows state their defaults as prose, so pin them to the
    /// enforced constants (ADR-0435): a changed constant must fail here.
    #[cfg(feature = "http")]
    #[test]
    fn serve_help_renders_the_http_defaults_from_the_shared_constants() {
        let help = command_help(HelpTopic::Serve);
        for expected in [
            format!("else {}.", relate_http::DEFAULT_TX_IDLE_TIMEOUT_SECS),
            format!("else {}.", relate_http::DEFAULT_MAX_OPEN_TRANSACTIONS),
        ] {
            assert!(help.contains(&expected), "{expected:?} missing:\n{help}");
        }
    }

    /// The admission defaults (ADR-0451) and the traversal bounds are
    /// rendered from the shared constants the surfaces and the engine
    /// enforce: a changed cap, deadline, or bound fails here.
    #[cfg(any(feature = "http", feature = "mcp"))]
    #[test]
    fn serve_help_renders_the_admission_defaults_from_the_shared_constants() {
        let help = command_help(HelpTopic::Serve);
        for expected in [
            relate_serve::DEFAULT_MAX_CONNECTIONS.to_string(),
            format!("else {}.", relate_serve::DEFAULT_HEADER_DEADLINE.as_secs()),
            format!("else {}.", relate_serve::DEFAULT_BODY_DEADLINE.as_secs()),
            format!("(1 through {}).", relate::MAX_TRAVERSAL_DEPTH_CEILING),
            format!("else {}. An", relate::MAX_TRAVERSAL_DEPTH),
        ] {
            assert!(help.contains(&expected), "{expected:?} missing:\n{help}");
        }
    }

    #[test]
    fn serve_help_documents_the_access_flags() {
        // ADR-0306: the synopsis segment plus one row per flag, in every
        // serve build (the flags are not per-surface).
        let help = command_help(HelpTopic::Serve);
        assert!(help.contains("[--read-only[=FRESHNESS]]"), "{help}");
        assert!(help.contains("frozen"), "{help}");
        assert!(help.contains("refuses .rl"), "{help}");
        assert!(help.contains(":memory:"), "{help}");
        assert!(help.contains("no writer lease"), "{help}");
    }
}
