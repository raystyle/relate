//! Relate output formatter.
//!
//! Formats query results as table, CSV, JSON, JSONL, Markdown, TOON,
//! Cypher, or a speedscope evented profile. The renderers live in
//! per-family modules: [`table`] (table + markdown) and [`plan_table`]
//! (the EXPLAIN/PROFILE plan table layout), both laying out through the
//! shared grid engine in [`layout`], plus [`csv`], [`json`] (json/jsonl/
//! envelope and the shared row projection), [`cypher`] (`.mode cypher` and
//! the canonical literal rendering), [`toon`], and `speedscope` (a PROFILE
//! plan tree as a speedscope evented-profile document). The boundary's
//! plan-wire composition — the one crossing and render every
//! plan-carrying surface reads — lives in `plan_wire`.

#![forbid(unsafe_code)]

mod csv;
mod cypher;
mod escape;
mod json;
mod layout;
mod notifications;
mod plan_table;
mod plan_wire;
pub mod recording;
mod speedscope;
mod table;
mod toon;

pub use cypher::{cypher_identifier, cypher_literal, is_cypher_scalar};
pub(crate) use cypher::{is_bare_identifier, quoted_literal};
pub use escape::{sanitize_error_text, strip_unsafe_output_chars};
pub use layout::{text_grid_lines, ColumnAlign};
pub use plan_table::{plan_header_lines, plan_text_lines};
pub use plan_wire::{plan_presentation, plan_text_of, plan_wire_forms, PlanWireForms};

use std::io::Write;

use indexmap::IndexMap;
use relate_model::wire::Notification;
pub use relate_model::wire::RowCapBy;
use relate_model::CypherValue;

/// One row of the mode vocabulary table ([`Mode::ALL`]): the variant,
/// its canonical name, its accepted aliases, and whether it is
/// machine-readable JSON — named fields, the `NotificationRow`
/// precedent, so accessors read what they mean, never a tuple
/// position.
struct ModeRow {
    mode: Mode,
    name: &'static str,
    aliases: &'static [&'static str],
    is_json: bool,
}

/// Output format mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Table,
    Csv,
    Json,
    Jsonl,
    /// One compact `{columns, rows, truncated}` object per result set
    /// (ADR-0195).
    Envelope,
    Markdown,
    Cypher,
    /// Token-Oriented Object Notation: one `rows[N]{col,…}:` header plus one
    /// comma-separated line per row (ADR-0239).
    Toon,
    /// A `PROFILE` plan tree as one speedscope evented-profile JSON
    /// document (`speedscope` module) — one frame per operator, `O`/`C`
    /// events in nanoseconds. A `PROFILE` statement only; a plain query
    /// or an `EXPLAIN` tree is an error (no per-operator times).
    Speedscope,
}

impl Mode {
    /// Every mode with its canonical name, its accepted aliases, and whether
    /// it is machine-readable JSON. The one table the `--mode` parser, the
    /// "expected one of" text, the help line and `is_json` are all built from,
    /// so adding a mode is one row here (the `format` dispatch and telemetry
    /// `From` matches are exhaustive, so the compiler flags those).
    const ALL: &'static [ModeRow] = &[
        ModeRow {
            mode: Mode::Table,
            name: "table",
            aliases: &["ascii"],
            is_json: false,
        },
        ModeRow {
            mode: Mode::Csv,
            name: "csv",
            aliases: &[],
            is_json: false,
        },
        ModeRow {
            mode: Mode::Json,
            name: "json",
            aliases: &[],
            is_json: true,
        },
        ModeRow {
            mode: Mode::Jsonl,
            name: "jsonl",
            aliases: &[],
            is_json: true,
        },
        ModeRow {
            mode: Mode::Envelope,
            name: "envelope",
            aliases: &[],
            is_json: true,
        },
        ModeRow {
            mode: Mode::Markdown,
            name: "markdown",
            aliases: &["md"],
            is_json: false,
        },
        ModeRow {
            mode: Mode::Cypher,
            name: "cypher",
            aliases: &[],
            is_json: false,
        },
        ModeRow {
            mode: Mode::Toon,
            name: "toon",
            aliases: &[],
            is_json: false,
        },
        ModeRow {
            mode: Mode::Speedscope,
            name: "speedscope",
            aliases: &[],
            is_json: true,
        },
    ];

    /// Every mode in table order — the typed enumeration consumers
    /// iterate directly instead of round-tripping through
    /// [`Mode::names_in_order`] and [`Mode::parse`].
    pub fn all() -> impl Iterator<Item = Self> {
        Self::ALL.iter().map(|row| row.mode.clone())
    }

    /// The canonical mode names in table order — the enumeration
    /// consumers iterate (tests included) and [`Mode::names`] joins:
    /// derived from the one table, so there is no second literal to
    /// drift.
    pub fn names_in_order() -> impl Iterator<Item = &'static str> {
        Self::ALL.iter().map(|row| row.name)
    }

    /// The canonical mode names joined with `", "`, in the order the CLI lists
    /// them: the text of every "expected one of" message and help line.
    pub fn names() -> String {
        Self::names_in_order().collect::<Vec<_>>().join(", ")
    }

    /// Parse a mode string (case-insensitive, canonical name or alias).
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.to_lowercase();
        Self::ALL
            .iter()
            .find(|row| row.name == s || row.aliases.contains(&s.as_str()))
            .map(|row| row.mode.clone())
    }

    /// This mode's row of the table — the one lookup every accessor
    /// ([`Mode::name`], [`Mode::is_json`]) reads from, so the table has
    /// one find and one completeness invariant, not one per column.
    fn row(&self) -> &ModeRow {
        Self::ALL
            .iter()
            .find(|row| &row.mode == self)
            .expect("every Mode variant has a table row")
    }

    /// The mode's canonical name — the spelling [`Mode::names`] lists —
    /// from the same table, so a parsed alias (`md`) reports its
    /// canonical spelling (`markdown`) wherever a consumer prints it.
    pub fn name(&self) -> &'static str {
        self.row().name
    }

    /// Whether the mode is machine-readable JSON, so a failure also carries
    /// the ADR-0194 error envelope on stdout.
    pub fn is_json(&self) -> bool {
        self.row().is_json
    }
}

/// Formats query results for output.
pub struct Formatter {
    pub mode: Mode,
    pub headers: bool,
    /// Pretty-print the `json` mode (ADR-0240). Only `Mode::Json` consults
    /// it; `jsonl` and `envelope` are always compact.
    pub pretty: bool,
    /// The jsonl terminal timing line's opt-in (ADR-0581). Only
    /// `Mode::Jsonl` consults it: the `json`/`envelope` riders and the
    /// `toon` terminal entries always render when a stamp is passed.
    /// Defaults on — the library's render-when-passed behavior — while the
    /// CLI sets it once per run from its `--timings` flag, off by default,
    /// so its jsonl stream is pure rows. Named distinctly from
    /// [`StatementMeta::timings`], the per-statement stamp this gate
    /// reads: availability and rendering are two facts.
    pub render_timings: bool,
    /// The total display width the grid must fit (LABS-399) — the terminal
    /// width, when the caller knows it. `None` keeps the natural width: the
    /// stable choice for piped output. `table` and `plan_table` wrap cells
    /// to fit it; `markdown` ignores it (a GFM table has no wrapped cells).
    pub width: Option<usize>,
}

/// The row-cap cut (ADR-0196/0403): re-exported directly from `relate-model`
/// so every machine mode and MCP envelope shares one wire type (`total` +
/// `by`, with `kept` supplied by the rendered rows at emit time).
pub use relate_model::wire::RowCapRecord as RowCap;

/// The plan-derived query type's wire key (ADR-0162/ADR-0332, REL8-2806):
/// the `json`/`jsonl` plan object's, the `envelope` key, toon's entry
/// header — one spelling consulted at every emit site, the
/// [`relate_model::wire::ROW_CAP_KEY`] pattern, so a rename can never diverge between
/// modes.
pub(crate) const QUERY_TYPE_KEY: &str = "queryType";

/// The structured plan tree's wire key (ADR-0345): [`QUERY_TYPE_KEY`]'s
/// sibling — the one spelling every machine mode's plan emit site
/// consults (the json family's plan object, toon's entry header).
pub(crate) const PLAN_KEY: &str = "plan";

/// The timing rider's two keys (LABS-1120, ADR-0581): one spelling each,
/// consulted by the json family's [`timing_members`] helper and toon's
/// terminal entries, so the rider can never diverge between modes.
/// (The e2e suites' literal pins are the golden contract, by design.)
pub(crate) const TIMINGS_KEY: &str = "timings";
/// [`TIMINGS_KEY`]'s sibling: the plan-cache outcome's key.
pub(crate) const PLAN_CACHE_KEY: &str = "planCache";

/// Per-statement execution kind carried by [`StatementMeta`].
///
/// Separates plain runs, `EXPLAIN` (no data rows, no row cap), and `PROFILE`
/// (plan presentation alongside optional row cap) so impossible combinations
/// such as a capped `EXPLAIN` or a plan paired with plain-run notifications
/// are unrepresentable at compile time.
#[derive(Debug)]
pub enum StatementKind<'a> {
    /// A plain statement with no plan tree.
    Plain {
        /// The row-cap cut (ADR-0196/0403) when the caller capped `rows`.
        row_cap: Option<RowCap>,
        /// Plain-run schema notifications (ADR-0876).
        notifications: &'a [Notification],
    },
    /// An `EXPLAIN` statement (ADR-0359): carries only its plan presentation
    /// (which owns its notification list).
    Explain(Box<PlanPresentation<'a>>),
    /// A `PROFILE` statement (LABS-373): carries its plan presentation and
    /// optional row-cap cut.
    Profile {
        plan: Box<PlanPresentation<'a>>,
        row_cap: Option<RowCap>,
    },
}

impl Default for StatementKind<'_> {
    fn default() -> Self {
        Self::Plain {
            row_cap: None,
            notifications: &[],
        }
    }
}

impl<'a> StatementKind<'a> {
    /// Classify a `QueryResult` into `Plain`, `Explain`, or `Profile` in one
    /// step (ADR-0359, ADR-0628).
    ///
    /// # Errors
    ///
    /// Fails with a typed capacity refusal when the plan nests past
    /// [`relate::MAX_PLAN_WIRE_DEPTH`] container levels (ADR-0628).
    pub fn of(result: &'a relate::QueryResult) -> relate::Result<Self> {
        let Some(tree) = result.plan_root() else {
            return Ok(Self::Plain {
                row_cap: None,
                notifications: result.notifications(),
            });
        };
        let forms = plan_wire_forms(tree)?;
        let plan = Box::new(PlanPresentation {
            wire: forms.wire,
            tree: forms.tree,
            header: plan_header_lines(tree.statement_echo()),
            notifications: result.notifications(),
        });
        Ok(if tree.is_profiled() {
            Self::Profile {
                plan,
                row_cap: None,
            }
        } else {
            Self::Explain(plan)
        })
    }

    pub(crate) fn plan(&self) -> Option<&PlanPresentation<'a>> {
        match self {
            Self::Plain { .. } => None,
            Self::Explain(plan) | Self::Profile { plan, .. } => Some(plan),
        }
    }

    /// Whether this statement carries a plan presentation (`Explain` or `Profile`).
    pub fn has_plan(&self) -> bool {
        self.plan().is_some()
    }

    pub(crate) fn notifications(&self) -> &'a [Notification] {
        match self {
            Self::Plain { notifications, .. } => notifications,
            Self::Explain(plan) | Self::Profile { plan, .. } => plan.notifications,
        }
    }

    pub(crate) fn row_cap(&self) -> Option<RowCap> {
        match self {
            Self::Plain { row_cap, .. } | Self::Profile { row_cap, .. } => *row_cap,
            Self::Explain(_) => None,
        }
    }

    pub(crate) fn carries_rows(&self) -> bool {
        match self {
            Self::Explain(_) => false,
            Self::Plain { .. } | Self::Profile { .. } => true,
        }
    }
}

/// The per-statement metadata [`Formatter::format`] carries beside columns
/// and rows: one bundle, so new engine-stamped metadata extends the struct
/// instead of widening the shared signature.
#[derive(Debug)]
#[cfg_attr(test, derive(Default))]
pub struct StatementMeta<'a> {
    /// The engine-stamped per-column type names (ADR-0224) — same length
    /// and order as `columns`; `envelope` reports it as `"columnTypes"`
    /// beside `"columns"`.
    pub column_types: &'a [String],
    /// Statement execution kind (`Plain`, `Explain`, or `Profile`) and its
    /// phase-specific metadata (row-cap cut, plan presentation, and
    /// notifications).
    pub kind: StatementKind<'a>,
    /// The statement's timing stamp (LABS-1120): rendered as `timings` plus
    /// `planCache` in serializing modes (`envelope`, `json`, `toon`, and
    /// `jsonl` while [`Formatter::render_timings`] is on); `None` omits both
    /// keys.
    pub timings: Option<relate_model::wire::TimingStampMs>,
    /// The executed result's own facts, rendered by `envelope` as `queryType`,
    /// `counters` and `effect` so a client holding only the envelope can tell
    /// whether the statement wrote. The one holder of the result's query type
    /// for every plan and envelope emit site.
    pub outcome: StatementOutcome,
}

/// The facts of one executed result an `envelope` reports beyond its rows:
/// the plan-derived query type, the 11 mutation counters and the engine's
/// effect record (ADR-0402). Every one is read from the result as it
/// stands; none is derived by the formatter.
#[derive(Debug, Clone)]
pub struct StatementOutcome {
    pub query_type: relate::QueryType,
    pub stats: relate::QueryStats,
    pub effect: relate::StatementEffect,
}

/// Test fixtures render results that never ran: the read-only, nothing-changed
/// outcome stands in for the facts of an executed result. Production code
/// builds the outcome from its result and has no such default.
#[cfg(test)]
impl Default for StatementOutcome {
    fn default() -> Self {
        Self {
            query_type: relate::QueryType::Read,
            stats: relate::QueryStats::default(),
            effect: relate::StatementEffect::None,
        }
    }
}

impl<'a> StatementMeta<'a> {
    pub(crate) fn plan(&self) -> Option<&PlanPresentation<'a>> {
        self.kind.plan()
    }

    pub(crate) fn notifications(&self) -> &'a [Notification] {
        self.kind.notifications()
    }

    pub(crate) fn row_cap(&self) -> Option<RowCap> {
        self.kind.row_cap()
    }
}

pub(crate) enum PlanMember<'a> {
    Plan(&'a CypherValue),
    Notifications(&'a [Notification]),
    QueryType(&'a str),
}

/// The sealed plan payload carried by `StatementKind::Explain` and
/// `StatementKind::Profile` (ADR-0345, ADR-0357, ADR-0359), constructed once
/// inside [`StatementKind::of`]. The fields are `pub(crate)` so the bundle's
/// facts cannot desync; per-field renderer routing lives here.
#[derive(Debug)]
pub struct PlanPresentation<'a> {
    /// The Neo4j-facing wire value from [`plan_wire_forms`]: emitted by the
    /// serializing modes (`json`, `jsonl`, `envelope`, `toon`).
    pub(crate) wire: CypherValue,
    /// The engine's own wire form from [`plan_wire_forms`] (`EstimatedRows`
    /// stays an integer): read by the typed `plan_table` and `speedscope`
    /// walks.
    pub(crate) tree: CypherValue,
    /// The `table` plan presentation's prebuilt `Query:` / `Plan:` header
    /// lines.
    pub(crate) header: Vec<String>,
    /// The engine-derived notification list borrowed from the result:
    /// complete in `envelope`/`json`/`jsonl`/`toon`/`markdown`, filtered in
    /// `table`, omitted in `csv`/`cypher`.
    pub(crate) notifications: &'a [Notification],
}

impl<'a> PlanPresentation<'a> {
    /// The plan's machine-mode members; `query_type` is the result's
    /// plan-derived class (ADR-0162/ADR-0332), held once by
    /// [`StatementOutcome`].
    pub(crate) fn members(
        &self,
        query_type: relate::QueryType,
    ) -> [(&'static str, PlanMember<'_>); 3] {
        [
            (PLAN_KEY, PlanMember::Plan(&self.wire)),
            (
                relate_model::wire::notification_keys::NOTIFICATIONS,
                PlanMember::Notifications(self.notifications),
            ),
            (QUERY_TYPE_KEY, PlanMember::QueryType(query_type.as_str())),
        ]
    }
}

impl Formatter {
    /// Create a new formatter with the given mode. Pretty-printing defaults
    /// on, the historical library behavior; the CLI overrides it from the
    /// terminal detection (ADR-0240). The jsonl timing line likewise
    /// defaults on (ADR-0581); the CLI overrides it from `--timings`.
    pub fn new(mode: Mode) -> Self {
        Formatter {
            width: None,
            mode,
            headers: true,
            pretty: true,
            render_timings: true,
        }
    }

    /// Format query results and write to the given writer. `meta` is the
    /// per-statement metadata bundle ([`StatementMeta`]); both are
    /// arguments, not formatter state, because they vary per statement.
    /// This is the one-writer form: table mode's plan presentation shares
    /// this writer — [`Formatter::format_with`] is the diagnostic-writer
    /// form.
    pub fn format(
        &self,
        w: &mut dyn Write,
        columns: &[String],
        rows: &[IndexMap<String, CypherValue>],
        meta: StatementMeta<'_>,
    ) -> std::io::Result<()> {
        self.format_sinks(w, None, columns, rows, meta)
    }

    /// Format query results with a separate diagnostic writer. Table mode
    /// is the one mode that owns two streams: the data table goes to `w`
    /// and the plan presentation plus its notification block
    /// (ADR-0359/LABS-373, ADR-0363 decision 8) goes to `diagnostics`.
    /// Every other mode ignores `diagnostics` — its plan and notification
    /// payload rides `w` — so a caller may always pass both writers.
    pub fn format_with(
        &self,
        w: &mut dyn Write,
        diagnostics: &mut dyn Write,
        columns: &[String],
        rows: &[IndexMap<String, CypherValue>],
        meta: StatementMeta<'_>,
    ) -> std::io::Result<()> {
        self.format_sinks(w, Some(diagnostics), columns, rows, meta)
    }

    /// The one dispatch behind both public entry points: `diagnostics` is
    /// the table arm's separate plan stream, or `None` to share `w`.
    fn format_sinks(
        &self,
        w: &mut dyn Write,
        diagnostics: Option<&mut dyn Write>,
        columns: &[String],
        rows: &[IndexMap<String, CypherValue>],
        meta: StatementMeta<'_>,
    ) -> std::io::Result<()> {
        match self.mode {
            Mode::Table => self.format_table(w, diagnostics, columns, rows, meta),
            Mode::Csv => self.format_csv(w, columns, rows),
            Mode::Json => self.format_json(w, columns, rows, meta),
            Mode::Jsonl => self.format_jsonl(w, columns, rows, meta),
            Mode::Envelope => self.format_envelope(w, columns, rows, meta),
            Mode::Markdown => self.format_markdown(w, columns, rows, meta),
            Mode::Cypher => self.format_cypher(w, columns, rows),
            Mode::Toon => self.format_toon(w, columns, rows, meta),
            Mode::Speedscope => self.format_speedscope(w, columns, rows, meta),
        }
    }
}

/// The cell for `col` in `row`, or `Null` when the row lacks the column —
/// the one fallback rule shared by the JSON projection and the
/// toon/cypher renderers.
pub(crate) fn cell<'a>(row: &'a IndexMap<String, CypherValue>, col: &str) -> &'a CypherValue {
    static NULL: CypherValue = CypherValue::Null;
    row.get(col).unwrap_or(&NULL)
}

/// True for the CypherValue variants with no scalar rendering (graph,
/// vector and byte-array values): the one enumeration of the set, shared by
/// [`cypher::is_cypher_scalar`] and `json`'s display-string fallback, so
/// the renderers cannot disagree about it — a new non-scalar variant is a
/// compile error here (the match is exhaustive), not a silent `_` fallthrough
/// in two places.
pub(crate) fn is_graph_value(val: &CypherValue) -> bool {
    match val {
        CypherValue::Node { .. }
        | CypherValue::Relationship { .. }
        | CypherValue::Path { .. }
        | CypherValue::Geometry(_)
        | CypherValue::Vector { .. }
        // No Cypher literal for a byte array (ADR-0915).
        | CypherValue::Bytes(_) => true,
        CypherValue::Null
        | CypherValue::Bool(_)
        | CypherValue::Int(_)
        | CypherValue::Float(_)
        | CypherValue::Str(_)
        | CypherValue::Uuid(_)
        | CypherValue::List(_)
        | CypherValue::Map(_)
        | CypherValue::Date(_)
        | CypherValue::Time(..)
        | CypherValue::DateTime(..)
        | CypherValue::LocalDateTime(_)
        | CypherValue::Duration(_)
        | CypherValue::Point(_) => false,
    }
}

/// The one writer-to-`Vec<String>` policy behind every public
/// line-returning renderer: run `render` over a byte buffer and split the
/// UTF-8 output into owned lines. Writing to a `Vec` cannot fail, and the
/// renderers only ever write UTF-8, so both invariants are loud here
/// instead of re-spelled at each entry point.
pub(crate) fn rendered_lines(
    render: impl FnOnce(&mut Vec<u8>) -> std::io::Result<()>,
) -> Vec<String> {
    let mut out = Vec::new();
    render(&mut out).expect("writing rendered lines to a Vec never fails");
    String::from_utf8(out)
        .expect("the rendering writes UTF-8")
        .lines()
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests;
