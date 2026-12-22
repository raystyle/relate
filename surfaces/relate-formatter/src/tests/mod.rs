//! Formatter test suites, split by concern: per-mode smoke tests
//! (`formats`), CSV quoting/formula/control-char handling (`csv`), the
//! shared `cypher_literal` / `cypher_identifier` rendering
//! (`cypher_literal`), unicode-width table layout and `.width` truncation
//! (`table_layout`), `.mode cypher` emission (`cypher_mode`), terminal escape /
//! control-char hardening (`escape`), the JSON/JSONL rendering pins
//! (`json_pin`), cross-mode value rendering pins (`mode_pins`), the
//! speedscope evented-profile export pins (`speedscope`), end-to-end
//! `StatementKind` classification over an in-memory database
//! (`statement_kind`, ADR-0359/0628), the plan-text rendering pins over real
//! engine plan trees (`plan_text`, ADR-0359), and the per-mode notification
//! rendering (`notifications`, ADR-0363).

use super::*;
use relate_model::wire;
use unicode_width::UnicodeWidthStr;

mod csv;
mod cypher_literal;
mod cypher_mode;
mod escape;
mod formats;
mod identifier_round_trip;
mod json_pin;
mod mode_pins;
mod notifications;
mod plan_table;
mod plan_text;
mod speedscope;
mod statement_kind;
mod table_layout;
mod timings;

/// A fresh in-memory connection shared by the engine-backed formatter suites.
fn conn() -> relate::Connection {
    relate::Database::open(":memory:")
        .unwrap()
        .connect()
        .unwrap()
}

/// The one render scaffold for the whole suite: run `f` over a single
/// column-ordered fixture and return the output as a `String`. `plan` is
/// the structured-plan marker (ADR-0345) an EXPLAIN statement carries —
/// `None` for plain runs. Tests that need a knob (`headers`,
/// `column_widths`) configure their own `Formatter` and call this
/// directly; everything else goes through `render`/`render_plan`.
fn render_with_plan(
    f: Formatter,
    cols: &[String],
    rows: &[Vec<CypherValue>],
    plan: Option<&PlanFixture>,
    header: &[String],
) -> String {
    let kind = match plan {
        None => StatementKind::default(),
        Some(fixture) => notified_presentation(&fixture.value, header, &[], fixture.profiled),
    };
    render_with_meta(f, cols, rows, kind, None)
}

fn render_with_plan_roles(
    f: Formatter,
    cols: &[String],
    rows: &[Vec<CypherValue>],
    wire: &CypherValue,
    fixture: &PlanFixture,
    header: &[String],
) -> String {
    let kind = notified_presentation_roles(wire, &fixture.value, header, &[], fixture.profiled);
    render_with_meta(f, cols, rows, kind, None)
}

/// The envelope of a read-only result: `head` is the envelope up to and
/// including its `notifications` member, and the executed result's facts
/// (`queryType`, the canonical `counters`, `effect`) close it; spelled once so
/// a pin asserts only the part it is about.
fn envelope_of_a_read(head: &str) -> String {
    let counters =
        wire::stats_to_wire_json(&relate::query_stats_to_wire(&relate::QueryStats::default()));
    format!("{head},\"queryType\":\"r\",\"counters\":{counters},\"effect\":\"none\"}}\n")
}

fn render_with_meta(
    f: Formatter,
    cols: &[String],
    rows: &[Vec<CypherValue>],
    kind: StatementKind<'_>,
    timings: Option<wire::TimingStampMs>,
) -> String {
    render_with_outcome(f, cols, rows, kind, timings, StatementOutcome::default())
}

/// [`render_with_meta`] with the executed result's facts stated: the one
/// holder of the result's query type, counters and effect.
fn render_with_outcome(
    f: Formatter,
    cols: &[String],
    rows: &[Vec<CypherValue>],
    kind: StatementKind<'_>,
    timings: Option<wire::TimingStampMs>,
    outcome: StatementOutcome,
) -> String {
    let rows = ordered_rows(cols, rows);
    let column_types: Vec<String> = cols
        .iter()
        .map(|c| {
            wire::column_type_name(
                rows.first()
                    .and_then(|first| first.get(c))
                    .unwrap_or(&CypherValue::Null),
            )
            .to_string()
        })
        .collect();
    let mut out = Vec::new();
    f.format(
        &mut out,
        cols,
        &rows,
        StatementMeta {
            column_types: &column_types,
            kind,
            timings,
            outcome,
        },
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

fn render_cap(mode: Mode, cols: &[String], rows: &[Vec<CypherValue>], cap: RowCap) -> String {
    render_with_meta(
        Formatter::new(mode),
        cols,
        rows,
        StatementKind::Plain {
            row_cap: Some(cap),
            notifications: &[],
        },
        None,
    )
}

fn render_with(f: Formatter, cols: &[String], rows: &[Vec<CypherValue>]) -> String {
    render_with_plan(f, cols, rows, None, &[])
}

/// The one column-ordered-fixture mapping: pair each value with its column
/// name, so the row-shaped fixture the tests write turns into the
/// name-keyed rows the formatter takes.
fn ordered_rows(cols: &[String], rows: &[Vec<CypherValue>]) -> Vec<IndexMap<String, CypherValue>> {
    rows.iter()
        .map(|vals| cols.iter().cloned().zip(vals.iter().cloned()).collect())
        .collect()
}

/// Render `rows` under `mode` with a default `Formatter`.
fn render(mode: Mode, cols: &[String], rows: &[Vec<CypherValue>]) -> String {
    render_with(Formatter::new(mode), cols, rows)
}

/// Render `rows` under `mode` carrying a structured plan (ADR-0359) —
/// `header` is the plan table's own header lines (`plan_header_lines`);
/// `rows` are the statement's data rows (empty for an EXPLAIN run, which
/// has no rows of its own).
fn render_plan(
    mode: Mode,
    cols: &[String],
    rows: &[Vec<CypherValue>],
    plan: &PlanFixture,
    header: &[String],
) -> String {
    render_with_plan(Formatter::new(mode), cols, rows, Some(plan), header)
}

/// One boxed-table line's cells, normalized: the box's leading and
/// trailing pipes leave empty cells at the line's edges on some rows and
/// not others — drop them so the header's column indexes address every
/// operator row's cells the same way (the suite's one splitter — hoisted
/// here beside the fixtures so formats and plan_text share it).
fn boxed_cells(line: &str) -> Vec<&str> {
    let mut cells: Vec<&str> = line.split('|').map(str::trim).collect();
    while cells.first().is_some_and(|c| c.is_empty()) {
        cells.remove(0);
    }
    while cells.last().is_some_and(|c| c.is_empty()) {
        cells.pop();
    }
    cells
}

/// A plan fixture with its typed class (ADR-0344): the wire value plus
/// the classification its typed node states before conversion — the
/// scaffolds carry the pair, never a bare bool threaded by hand (the
/// class is a fact of the tree, `is_profiled()`).
struct PlanFixture {
    value: CypherValue,
    profiled: bool,
    /// The node's metrics (ADR-0344), carried beside the value so the
    /// assertions that render them consult the fixture's own facts,
    /// never magic copies of the numbers.
    metrics: Option<relate::ClauseMetrics>,
}

impl PlanFixture {
    /// One fixture from a typed node: the canonical conversion plus the
    /// node's own classification and metrics.
    fn of(node: &relate::PlanNode) -> PlanFixture {
        PlanFixture {
            value: relate::plan_value_to_cypher(&node.to_value())
                .expect("a fixture's plan tree sits far under the budget"),
            profiled: node.is_profiled(),
            metrics: node.metrics.clone(),
        }
    }
}

/// The structured plan fixture: a hand-built tree through the canonical
/// producer's own output (ADR-0344/0345). Never a hand-copy of the wire
/// form, so producer-to-consumer vocabulary drift fails in the tests
/// instead of shipping. Presence selects the plan presentation in table
/// mode, and the content (operatorType/args) builds the operator table.
fn plan_fixture() -> PlanFixture {
    PlanFixture::of(&relate::PlanNode::new(
        "ProduceResults",
        "1 item(s)".to_string(),
        Vec::new(),
        Vec::new(),
    ))
}

/// The PROFILE counterpart: the same ProduceResults node carrying metrics
/// (ADR-0344: metrics anywhere classifies the tree PROFILE) — the one
/// metrics-node spelling, so a test that wants the PROFILE shape and a
/// test that wants the metric columns read the same fixture.
fn profile_fixture() -> PlanFixture {
    PlanFixture::of(
        &relate::PlanNode::new(
            "ProduceResults",
            "1 item(s)".to_string(),
            Vec::new(),
            Vec::new(),
        )
        .with_metrics(Some(relate::ClauseMetrics {
            rows: Some(1),
            db_hits: 3,
            memory_bytes: 25,
            expression_built_bytes: 7,
            time_ns: 26_000,
            ..Default::default()
        })),
    )
}

/// The degenerate plan bundle the notified fixtures carry: one value in
/// both roles (the engine form and the Neo4j-facing form coincide), the
/// table header, and the engine-derived notification list — the test kit's
/// one constructor, so the six-field inventory is spelled once (production
/// construction is `StatementKind::of`'s alone).
fn notified_presentation<'a>(
    plan: &CypherValue,
    header: &[String],
    notifications: &'a [wire::Notification],
    profiled: bool,
) -> StatementKind<'a> {
    notified_presentation_roles(plan, plan, header, notifications, profiled)
}

/// [`notified_presentation`]'s two-role form (ADR-0357): `wire`, the
/// Neo4j-facing decorated value the serializing modes emit, beside `tree`,
/// the engine's own wire form the typed table/speedscope walk reads —
/// with the classification carried (the fixture's own fact), so a
/// machine-mode emit test can pin a non-`Read` rendering.
fn notified_presentation_roles<'a>(
    wire: &CypherValue,
    tree: &CypherValue,
    header: &[String],
    notifications: &'a [wire::Notification],
    profiled: bool,
) -> StatementKind<'a> {
    let bundle = Box::new(PlanPresentation {
        wire: wire.clone(),
        tree: tree.clone(),
        header: header.to_vec(),
        notifications,
    });
    if profiled {
        StatementKind::Profile {
            plan: bundle,
            row_cap: None,
        }
    } else {
        StatementKind::Explain(bundle)
    }
}

fn render_plan_notified(
    mode: Mode,
    cols: &[String],
    rows: &[Vec<CypherValue>],
    plan: &PlanFixture,
    header: &[String],
    notifications: &[wire::Notification],
) -> String {
    let kind = notified_presentation(&plan.value, header, notifications, plan.profiled);
    render_with_meta(Formatter::new(mode), cols, rows, kind, None)
}

/// CSV output for a single-column fixture: `header` is the column name and
/// `value` the single data cell. Returns the full output; the wrappers below
/// pick the line they assert on.
fn csv_output(header: &str, value: CypherValue) -> String {
    let cols = vec![header.to_string()];
    render(Mode::Csv, &cols, &[vec![value]])
}

/// CSV output for a single string value, returning the data line.
fn csv_value_line(value: &str) -> String {
    csv_output("v", CypherValue::Str(value.into()))
        .lines()
        .nth(1)
        .unwrap()
        .to_string()
}

/// CSV output for a single column name, returning the header line.
fn csv_header_line(header: &str) -> String {
    csv_output(header, CypherValue::Int(0))
        .lines()
        .next()
        .unwrap()
        .to_string()
}

/// Count markdown table pipes that are not escaped with a backslash.
fn count_unescaped_pipes(line: &str) -> usize {
    let mut chars = line.chars();
    let mut n = 0;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '|' => n += 1,
            _ => {}
        }
    }
    n
}

/// Display width of a rendered line (unicode-aware), used to assert that
/// every border/row line in a table lines up to the same visual width.
fn line_width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}
