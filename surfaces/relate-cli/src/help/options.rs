//! The query-run options block (ADR-0200): one atomic entry per flag, the
//! table the top-level `--help` and `query --help` render from and the
//! vocabulary their "did you mean" suggestions derive from.

use std::sync::OnceLock;

use crate::flags::namespace_names;
use crate::snapshot_codecs::codec_names;

/// One entry of the query-run options block: the headline line and its
/// continuation lines, kept together so a mid-block insertion cannot
/// separate a continuation from its flag, plus the long-flag names the
/// entry documents. [`session_flags`] derives the suggestion vocabulary
/// from this one table.
pub(crate) struct OptionEntry {
    /// The headline line (no trailing newline). `{modes}` and `{formats}`
    /// `{slot}` are the build- and caller-dependent values [`substitute`]
    /// fills.
    pub(crate) headline: &'static str,
    /// The entry's continuation lines, each rendered under its headline.
    pub(crate) continuation: &'static [&'static str],
    /// The long flags this entry documents (empty for the `--` row and the
    /// REPL note, which document none).
    pub(crate) flags: &'static [&'static str],
}

/// The `--database` entry's target-axis continuation lines (LABS-903,
/// ADR-0500): the flag names the store to open — never a URL; a remote
/// store is a `--load` source. Stated in every build, so the axis split is
/// wherever the flag is listed.
const DATABASE_TARGET_LINES: &[&str] = &[
    "                       The store to open — never a URL: a remote store is a --load",
    "                       source",
];

/// The `--snapshot-format` entry's continuation lines: an installed codec
/// extension's format exactly when the build carries the extension system
/// (ADR-0834).
#[cfg(feature = "extensions")]
const SNAPSHOT_FORMAT_LINES: &[&str] = &[
    "                       F may also be an installed codec extension's format: the",
    "                       folder's files open as a live store; a folder store",
    "                       reopens with its recorded codec without F",
];
#[cfg(not(feature = "extensions"))]
const SNAPSHOT_FORMAT_LINES: &[&str] = &[];

/// The `--load` entry's continuation lines (LABS-903, ADR-0500): the
/// two-axis grammar's dispositions, plus the remote fetch story exactly
/// when the build compiles its fetch — the `--fetch-params` entry's
/// precedent — while the flag itself (and its URL parsing) exists in every
/// build. The base lines are restated per arm (a const slice cannot spread
/// another const slice), the price of one gated continuation slot.
#[cfg(feature = "remote-database")]
const LOAD_LINES: &[&str] = &[
    "                       https URL. With :memory: (the default target) the source is",
    "                       turned into the in-memory store: a read-only open that releases",
    "                       the source after the load (nothing is held open or locked, so",
    "                       it can be deleted or opened writable underneath). With a",
    "                       --database path the source is cloned there and the store opens",
    "                       normally (the target must not exist yet). --read-only=live is",
    "                       refused",
    "                       An https URL is fetched to a private temp copy — a GitHub blob",
    "                       or raw link is rewritten to its raw form; a remote folder store",
    "                       is not supported. Nothing is kept: the memory target releases",
    "                       the copy after the load, a path target removes it after the",
    "                       clone",
];
#[cfg(not(feature = "remote-database"))]
const LOAD_LINES: &[&str] = &[
    "                       https URL. With :memory: (the default target) the source is",
    "                       turned into the in-memory store: a read-only open that releases",
    "                       the source after the load (nothing is held open or locked, so",
    "                       it can be deleted or opened writable underneath). With a",
    "                       --database path the source is cloned there and the store opens",
    "                       normally (the target must not exist yet). --read-only=live is",
    "                       refused",
    "                       An https URL parses here and fails closed at the fetch — enable",
    "                       the remote-database feature to fetch one",
];

/// The query-run options block, one atomic entry per flag (ADR-0200).
/// `--fetch-params` and the REPL note are listed only in builds that
/// document them, like the help page does.
pub(crate) const OPTION_ENTRIES: &[OptionEntry] = &[
    OptionEntry {
        headline: "  -h, --help    Show this help and exit",
        continuation: &[],
        flags: &["-h", "--help"],
    },
    OptionEntry {
        headline: "  --version     Show version and license and exit (with --json: one JSON object)",
        continuation: &[],
        flags: &["--version"],
    },
    OptionEntry {
        headline:
            "  -d, --database PATH  Database directory, .rl bundle, or :memory: (default :memory:)",
        continuation: DATABASE_TARGET_LINES,
        flags: &["-d", "--database"],
    },
    OptionEntry {
        headline: "  --json        Output as JSON (indented on a terminal, compact when piped)",
        continuation: &[],
        flags: &["--json"],
    },
    OptionEntry {
        headline: "  --csv         Output as CSV",
        continuation: &[],
        flags: &["--csv"],
    },
    OptionEntry {
        headline: "  --markdown    Output as Markdown",
        continuation: &[],
        flags: &["--markdown"],
    },
    OptionEntry {
        headline: "  --jsonl       Output as JSON Lines",
        continuation: &[],
        flags: &["--jsonl"],
    },
    OptionEntry {
        headline: "  --toon        Output as TOON (one header line, one line per row)",
        continuation: &[],
        flags: &["--toon"],
    },
    OptionEntry {
        headline: "  --noheader    Disable column headers",
        continuation: &[],
        flags: &["--noheader"],
    },
    OptionEntry {
        headline: "  --mode MODE   Set output mode ({modes})",
        continuation: &[
            "                default: table on a terminal, jsonl when stdout is piped or redirected",
            "                (toon instead of jsonl when agent mode is on)",
        ],
        flags: &["--mode"],
    },
    OptionEntry {
        headline: "  --format MODE Alias of --mode",
        continuation: &[],
        flags: &["--format"],
    },
    OptionEntry {
        headline: "  --pretty      Indent JSON output even when stdout is not a terminal",
        continuation: &[],
        flags: &["--pretty"],
    },
    OptionEntry {
        headline: "  --timings     Append the per-statement timing line to --jsonl output (default off)",
        continuation: &[],
        flags: &["--timings"],
    },
    OptionEntry {
        headline: "  --param N=V   Bind a Cypher parameter (repeatable; V parsed as JSON (scalar, array, or map), bare words are strings)",
        continuation: &[],
        flags: &["--param"],
    },
    #[cfg(feature = "fetch-params")]
    OptionEntry {
        headline: "  --fetch-params N=SRC  Fetch a URL or read a file (http, https, file path), parse it as JSON, and bind it as the parameter N (repeatable)",
        continuation: &[],
        flags: &["--fetch-params"],
    },
    OptionEntry {
        headline: "  --snapshot-format F  Snapshot codec ({formats}); empty dir or unbootstrapped vault",
        continuation: SNAPSHOT_FORMAT_LINES,
        flags: &["--snapshot-format"],
    },
    OptionEntry {
        headline: "  --markdown-body-properties LIST  Markdown vault body properties (LIST or",
        continuation: &[
            "                       Label=LIST; entries separated by ';'; first bare, rest as",
            "                       ## sections; default: body)",
        ],
        flags: &["--markdown-body-properties"],
    },
    OptionEntry {
        headline: "  --preview NAME[,NAME]  Preview feature opt-in (same grammar as",
        continuation: &[
            "                       RELATE_PREVIEW; additive with it and the store's",
            "                       relate.yaml preview list; see SHOW SETTINGS)",
        ],
        flags: &["--preview"],
    },
    OptionEntry {
        headline: "  --wal-dir DIR        WAL directory (default <DATABASE>/wal)",
        continuation: &[],
        flags: &["--wal-dir"],
    },
    OptionEntry {
        headline: "  --checkpoint-interval-secs N  Timed checkpoint period; 0 disables",
        continuation: &[],
        flags: &["--checkpoint-interval-secs"],
    },
    OptionEntry {
        headline:
            "  --durability-mode MODE  WAL durability (full|everysecond|snapshot; default full,",
        continuation: &[
            "                       RELATE_DURABILITY_MODE)",
        ],
        flags: &["--durability-mode"],
    },
    OptionEntry {
        headline: "  --logical-graph-size-limit SIZE  Live graph + index cap (bytes or mb/mib/gb/gib)",
        continuation: &[
            "                       Refuses growing writes only; reads and --read-only",
            "                       opens are not refused",
        ],
        flags: &["--logical-graph-size-limit"],
    },
    OptionEntry {
        headline: "  --expression-memory-limit SIZE  Per-value expression build cap (bytes, mb/mib/gb/gib, or none)",
        continuation: &[
            "                       Default: 256 MiB. Guards against one statement",
            "                       building a pathological single value; raise it, or",
            "                       pass none for known bulk pipelines",
        ],
        flags: &["--expression-memory-limit"],
    },
    OptionEntry {
        headline: "  --concurrent-logical-workspace-limit SIZE  Shared logical-workspace pool (bytes or mb/mib/gb/gib)",
        continuation: &[
            "                       A positive value turns admission on. Omit, or an",
            "                       unset RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT,",
            "                       leaves it off. 0 is rejected",
        ],
        flags: &["--concurrent-logical-workspace-limit"],
    },
    OptionEntry {
        headline: "  --max-traversal-depth N  Largest explicit traversal hop bound (1-10000; default 500)",
        continuation: &[
            "                       A general enumeration query whose explicit hop bound",
            "                       exceeds this fails at admission with",
            "                       TraversalDepthExceeded (trail-mode shortest-path",
            "                       queries are exempt). This is a safety limit against",
            "                       excessive traversal work, not a database limit.",
            "                       RELATE_MAX_TRAVERSAL_DEPTH sets the default",
        ],
        flags: &["--max-traversal-depth"],
    },
    OptionEntry {
        headline: "  --safe               Refuse agent-typical dangerous statement shapes; --no-safe",
        continuation: &[
            "                       negates it. Refuses a new named node without a label, and",
            "                       a MATCH read without LIMIT or a reducing aggregate",
            "                       (collect() does not count). A policy, not a database",
            "                       limit. RELATE_SAFE_MODE=1/0 sets the default; off",
            "                       unless asked.",
        ],
        flags: &["--safe", "--no-safe"],
    },
    #[cfg(feature = "vortex-store")]
    OptionEntry {
        headline: "  --vortex-store      Attach the experimental Vortex columnar property store",
        continuation: &[
            "                       at open: point reads and the equality and",
            "                       aggregate lookups route to it, writes publish through",
            "                       its delta overlay; answers and the Cypher dialect are",
            "                       unchanged. Needs the vortex-store build feature; the",
            "                       same opt-in is RELATE_PREVIEW=vortex-store (then on for",
            "                       every open in the process).",
        ],
        flags: &["--vortex-store"],
    },
    OptionEntry {
        headline: "  --agent-mode         Force agent ergonomics on (the row cap's default and the",
        continuation: &[
            "                       toon piped default); pairs with --max-rows.",
            "                       --no-agent-mode turns them off (the -mode suffix stays",
            "                       clear of the skill-install harness selector).",
            "                       Precedence: the flag, then RELATE_AGENT_MODE=1/0,",
            "                       then harness detection (piped runs only). The explicit",
            "                       acts print a one-line announcement; detection stays silent",
        ],
        flags: &["--agent-mode", "--no-agent-mode"],
    },
    OptionEntry {
        headline: "  --max-rows N         Print at most N rows per statement; 0 = unlimited.",
        continuation: &[
            "                       Default: 100 under a detected agent harness with stdout",
            "                       not a terminal, unlimited otherwise (RELATE_MAX_ROWS)",
            "                       Agent runs also stop at 64 KiB (RELATE_MAX_OUTPUT_BYTES)",
        ],
        flags: &["--max-rows"],
    },
    OptionEntry {
        headline: "  --width N            Wrap the human table to N display columns; the widest",
        continuation: &[
            "                       columns shrink and their cells wrap over lines.",
            "                       Default: the terminal width, else an exported COLUMNS",
            "                       (both floored at 20), else the natural width",
        ],
        flags: &["--width"],
    },
    OptionEntry {
        headline: "  --timeout DURATION   Cancel a statement that runs longer (500ms, 10s, 2m;",
        continuation: &["                       bare number = seconds; 0 disables). Exit code 7"],
        flags: &["--timeout"],
    },
    OptionEntry {
        headline: "  --load SOURCE        Load a store's content from a .rl path, a directory, or an",
        continuation: LOAD_LINES,
        flags: &["--load"],
    },
    OptionEntry {
        headline:
            "  --read-only[=FRESH]  Open an existing database without writing or checkpointing.",
        continuation: &[
            "                       FRESH is snapshot (default: a frozen snapshot at open) or",
            "                       live (tail the WAL and follow the writer's commits;",
            "                       refused for .rl, :memory:, and unbootstrapped vaults).",
            "                       Attach the value (--read-only=live); once per run.",
            "                       A native directory can be open beside a writer. A .rl file",
            "                       opens only while no writer holds it. :memory: rejects writes",
            "                       and creates nothing",
        ],
        flags: &["--read-only"],
    },
    OptionEntry {
        headline: "  --load-csv-dir PATH  Allow local LOAD CSV under this directory (default denied; overrides RELATE_LOAD_CSV_DIR)",
        continuation: &[],
        flags: &["--load-csv-dir"],
    },
    OptionEntry {
        headline: "  --load-csv-max-bytes SIZE  Per-file LOAD CSV byte cap, 1 to 64 MiB (bytes, mb/mib/gb/gib; default 8 MiB; overrides RELATE_LOAD_CSV_MAX_BYTES)",
        continuation: &[],
        flags: &["--load-csv-max-bytes"],
    },
    #[cfg(feature = "load-csv-remote")]
    OptionEntry {
        headline: "  --load-csv-remote    Allow LOAD CSV to fetch http(s) URLs (default denied; redirects followed, an https URL never downgrades; read under the per-file cap, --load-csv-max-bytes, default 8 MiB)",
        continuation: &[],
        flags: &["--load-csv-remote"],
    },
    OptionEntry {
        headline: "  --history VALUE      Interactive shell history: a file path, in-memory or disable",
        continuation: &[
            "                       (default: .relate/history in a project with a .relate folder,",
            "                       else ~/.relate/history; RELATE_HISTORY)",
        ],
        flags: &["--history"],
    },
    OptionEntry {
        headline: "  --namespace NAME     Session namespace ({namespaces}; default neo4j)",
        continuation: &[],
        flags: &["--namespace"],
    },
    OptionEntry {
        headline: "  -c, --command Q      One-shot statement or `;`-separated list (same as positional {slot})",
        continuation: &[],
        flags: &["-c", "--command"],
    },
];

/// The options block's non-flag tail (ADR-0200): the `--` separator row
/// and the REPL prose note, split from [`OPTION_ENTRIES`] so
/// [`session_options_text`] has an explicit boundary to render verb-scoped
/// entries at — ahead of this tail, inside the flag run, exactly once
/// (never re-tested per row: two rows here carry no flags).
pub(crate) const OPTION_TAIL: &[OptionEntry] = &[
    OptionEntry {
        headline: "  --            Treat all following arguments as positional",
        continuation: &[],
        flags: &[],
    },
    #[cfg(feature = "repl")]
    OptionEntry {
        headline: "On a TTY, the interactive shell supports readline-style editing (arrow keys, Home/End).",
        continuation: &[],
        flags: &[],
    },
];

/// The `query` verb's scoped entries (ADR-0773): flags the bare path-first
/// form rejects, so they cannot live in [`OPTION_ENTRIES`] (the top-level
/// page's and its parser's table). Same entry contract — rendered through
/// [`entry_text`] on the query page, feeding [`query_flags`] — so a new
/// verb-scoped flag is one row here, never a hand-spelled block beside the
/// table.
pub(crate) const QUERY_OPTION_ENTRIES: &[OptionEntry] = &[OptionEntry {
    headline: "  --classify     Classify each statement without executing it: the plan-derived",
    continuation: &[
        "                 query type (r/w/rw/s), the plan tree and the plan-time",
        "                 notifications, rendered like an EXPLAIN run's result — the",
        "                 machine modes carry it as the queryType key beside the plan.",
        "                 A statement that cannot be planned fails with the same error",
        "                 a plain run reports",
    ],
    flags: &["--classify"],
}];

/// The one derivation behind both vocabularies: every flag the given
/// entries document, in table order.
fn collect_flags<'a>(entries: impl Iterator<Item = &'a OptionEntry>) -> Vec<&'static str> {
    entries.flat_map(|entry| entry.flags).copied().collect()
}

/// The verb-scoped flags' effects, one variant per flag — the table row
/// carries its spelling AND its action, so a new row can never be
/// silently admitted onto the wrong field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryScoped {
    /// `--classify` (ADR-0773): the plan-only classification run.
    Classify,
}

/// Whether the flag is verb-scoped to `query` (ADR-0773): membership reads
/// [`QUERY_OPTION_ENTRIES`] (the scope's one home), the action maps the
/// flag's identity — a new scoped flag adds its row AND its variant arm
/// here, so it can never be silently admitted onto the wrong field.
pub(crate) fn query_scoped(flag: &str) -> Option<QueryScoped> {
    let member = QUERY_OPTION_ENTRIES
        .iter()
        .any(|entry| entry.flags.contains(&flag));
    if !member {
        return None;
    }
    match flag {
        "--classify" => Some(QueryScoped::Classify),
        _ => None,
    }
}

/// The long-only projection (`--` spellings) — the suggestion lists' one
/// filter: a suggestion names the documented long form; the short forms
/// stay the parser's aliases.
pub(crate) fn long_only(flags: &[&'static str]) -> Vec<&'static str> {
    flags
        .iter()
        .copied()
        .filter(|f| f.starts_with("--"))
        .collect()
}

/// Every long flag the query session documents, for "did you mean"
/// suggestions on an unknown flag — derived from [`OPTION_ENTRIES`], the one
/// table the help page renders from, [`long_only`]. A
/// test pins it against the help page and
/// `tests/e2e_help.rs` feeds each entry to the real parser.
pub(crate) fn session_flags() -> &'static [&'static str] {
    static FLAGS: OnceLock<Vec<&'static str>> = OnceLock::new();
    FLAGS.get_or_init(|| long_only(&collect_flags(OPTION_ENTRIES.iter())))
}

/// The `query` verb's own flag vocabulary (its `CommandSpec::flags` row,
/// rendered as the command's `Flags:` block by `agent-context`): every
/// spelling the parser accepts, short forms included — derived from the
/// same two tables ([`OPTION_ENTRIES`] ∪
/// [`QUERY_OPTION_ENTRIES`]) through the one derivation, never a hand-typed
/// literal, so the help page and the command's flag table cannot drift.
pub(crate) fn query_flags() -> &'static [&'static str] {
    static FLAGS: OnceLock<Vec<&'static str>> = OnceLock::new();
    FLAGS.get_or_init(|| collect_flags(OPTION_ENTRIES.iter().chain(QUERY_OPTION_ENTRIES.iter())))
}

/// A placeholder's replacement-text provider, called with the command slot
/// (the one caller-supplied value; the build-dependent providers ignore it).
pub(crate) type PlaceholderProvider = fn(&str) -> String;

/// One placeholder token an [`OptionEntry`] line may carry and the provider
/// of its replacement text: the command slot is the one caller-supplied
/// value, the others are build-dependent. The vocabulary is this table — a
/// new placeholder is one row, and a test asserts every `{…}` token in the
/// entries is a known row.
pub(crate) const PLACEHOLDERS: &[(&str, PlaceholderProvider)] = &[
    ("{slot}", str::to_string),
    ("{modes}", |_| relate_formatter::Mode::names()),
    // The flag's values — the codec names, from the one vocabulary list
    // (flags::snapshot_format).
    ("{formats}", |_| codec_names("|")),
    // The listed namespaces (ADR-0830: a hidden one is never named).
    ("{namespaces}", |_| namespace_names("|")),
];

/// Fill an entry line's build- and caller-dependent placeholders from
/// [`PLACEHOLDERS`].
pub(crate) fn substitute(line: &str, command_slot: &str) -> String {
    let mut line = line.to_string();
    for (token, provider) in PLACEHOLDERS {
        if line.contains(token) {
            line = line.replace(token, &provider(command_slot));
        }
    }
    line
}

/// An entry's lines, headline first: the one traversal of "what lines make
/// up an entry", walked by [`entry_text`] and the placeholder test.
pub(crate) fn entry_lines(entry: &OptionEntry) -> impl Iterator<Item = &'static str> {
    std::iter::once(entry.headline).chain(entry.continuation.iter().copied())
}

/// One entry rendered whole: its substituted headline, then each
/// continuation line, newline-terminated — the one builder both
/// [`session_options_text`] and the help test walk.
pub(crate) fn entry_text(entry: &OptionEntry, command_slot: &str) -> String {
    let mut s = String::new();
    for line in entry_lines(entry) {
        s.push_str(&substitute(line, command_slot));
        s.push('\n');
    }
    s
}

/// The one ordered traversal of the options table: flag entries, then the
/// caller's verb-scoped extras, then the non-flag tail — the section order
/// lives here, so every consumer (the renderer, the guard tests) walks the
/// same chain instead of chaining its own subset.
pub(crate) fn entries(extra: &[OptionEntry]) -> impl Iterator<Item = &OptionEntry> {
    OPTION_ENTRIES.iter().chain(extra).chain(OPTION_TAIL)
}

/// Shared query-run options block for top-level `--help` and `query --help`
/// (ADR-0200), rendered from [`OPTION_ENTRIES`]. `command_slot` names the
/// statement slot in the `-c` line. `extra` carries verb-scoped entries
/// (the query page's [`QUERY_OPTION_ENTRIES`], empty at the top level):
/// they render ahead of the `--` separator row — the first entry
/// documenting no flag — so a verb-scoped flag sits with the flag run,
/// never detached below the trailing prose.
pub(crate) fn session_options_text(command_slot: &str, extra: &[OptionEntry]) -> String {
    let mut s = String::from("Options:\n");
    for entry in entries(extra) {
        s.push_str(&entry_text(entry, command_slot));
    }
    s
}
