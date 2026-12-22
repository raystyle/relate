//! The response-envelope family: the canonical success envelope (with the
//! ADR-0491 phase-timing split), the error envelope, and the timing stamp
//! that bundles the total with its split.
//!
//! Lives in its own module beside the other wire families (the plan wire
//! form, the notification wire form), re-exported at the `wire` root so
//! `wire::response_envelope` stays the one public path.

use serde_json::{Map, Value};

use super::{json_f64, notification_keys, notifications_to_wire_json, Notification};

/// The statement's timing block as one wire value — the wire-side spelling
/// of the engine's result-header timing stamp: the ADR-0221 wall-clock
/// total (`elapsed_ms`) together with its always-on PARSE / PLAN / EXECUTE
/// split (ADR-0491) and the fine sub-split plus the plan-cache outcome
/// (LABS-1120), flattened to the envelope keys' own milliseconds. Bundled
/// like the engine bundles its stamp, so an envelope construction site
/// cannot carry the total without its split — and the canonical builder
/// stays under `clippy::too_many_arguments`.
///
/// PARSE is the front-end parse and lowering; PLAN is binding, logical
/// planning and the admission classification; EXECUTE is the dispatch —
/// or, for `EXPLAIN`, the plan render, that path's execute-equivalent
/// stage. The three are disjoint sub-windows of the window `elapsed_ms`
/// spans, so their sum never exceeds the total (the inter-stage gaps stay
/// in the total alone); milliseconds because this is the `elapsed_ms`
/// family it extends (Bolt's seconds rendering is that surface's own
/// conversion, per ADR-0491 §3). The LABS-1120 fine sub-windows partition
/// their coarse phase the same way; `plan_cache` explains a hit's
/// near-zero parse window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimingStampMs {
    /// The ADR-0221 wall-clock total, in milliseconds.
    pub elapsed_ms: f64,
    /// The PARSE stage, in milliseconds.
    pub parse_ms: f64,
    /// The PLAN stage, in milliseconds.
    pub plan_ms: f64,
    /// The EXECUTE stage, in milliseconds.
    pub execute_ms: f64,
    /// The PARSE stage's lexing-plus-AST-build sub-window, in milliseconds
    /// (LABS-1120) — zero on a plan-cache hit, which `plan_cache` explains.
    pub lex_parse_ms: f64,
    /// The PARSE stage's rewrite sub-window (the CIP-231 resolver), in
    /// milliseconds (LABS-1120) — zero on a plan-cache hit.
    pub rewrite_ms: f64,
    /// The PARSE stage's validation-and-lowering sub-window, in
    /// milliseconds (LABS-1120) — zero on a plan-cache hit.
    pub lower_ms: f64,
    /// The EXECUTE stage's result-generation sub-window, in milliseconds
    /// (LABS-1120) — zero on the `EXPLAIN` path, whose render is itself
    /// its result generation.
    pub result_generation_ms: f64,
    /// The statement's plan-cache outcome (LABS-1120) as the engine
    /// enum's own wire spelling (`PlanCacheOutcome::as_str`, kebab-case)
    /// — never re-spelled here: the engine crate pins the vocabulary
    /// against its enum with a test, so this field cannot drift from it.
    pub plan_cache: &'static str,
}

impl TimingStampMs {
    /// The nested `timings` object (LABS-1120): every duration key of the
    /// stamp under one object — the form the surfaces that had no flat
    /// `elapsed_ms` family before (the CLI machine modes, the HTTP Query
    /// API v2 envelope) carry, so those envelopes stay forward-compatible
    /// (a later phase joins the object, never the top level). The
    /// plan-cache outcome rides **beside** the object, never inside it —
    /// it is an outcome, not a duration. One builder for every surface, so
    /// the key set cannot drift between them.
    pub fn to_timings_json(&self) -> Value {
        let mut object = Map::new();
        insert_duration_keys(&mut object, self);
        Value::Object(object)
    }
}

/// The stamp's eight duration keys, each through the one f64 conversion —
/// THE table, consulted by both wire forms (the nested `timings` object
/// and the canonical envelope's flat family), so a key can never be added
/// to one form and not the other (found in review).
fn insert_duration_keys(object: &mut Map<String, Value>, stamp: &TimingStampMs) {
    object.insert("elapsed_ms".into(), json_f64(stamp.elapsed_ms));
    object.insert("parse_ms".into(), json_f64(stamp.parse_ms));
    object.insert("plan_ms".into(), json_f64(stamp.plan_ms));
    object.insert("execute_ms".into(), json_f64(stamp.execute_ms));
    object.insert("lex_parse_ms".into(), json_f64(stamp.lex_parse_ms));
    object.insert("rewrite_ms".into(), json_f64(stamp.rewrite_ms));
    object.insert("lower_ms".into(), json_f64(stamp.lower_ms));
    object.insert(
        "result_generation_ms".into(),
        json_f64(stamp.result_generation_ms),
    );
}

/// Optional truncation metadata carried by [`ResponseEnvelope`] when a
/// surface cuts rows at its row cap or byte budget (ADR-0403, ADR-0880):
/// carries `total` and `by`, while `kept` is derived from the rendered rows
/// inside [`response_envelope`] (or passed to [`Self::to_wire_json`]) so the
/// two counts cannot diverge or be transposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowCapRecord {
    pub total: usize,
    pub by: RowCapBy,
}

impl RowCapRecord {
    /// The truncation record's one wire shape (ADR-0403, ADR-0880):
    /// `{"kept": N, "total": M}`, plus `"by": "bytes"` when the byte budget —
    /// not the row cap — made the cut, so readers of the row-cap shape are
    /// unaffected. `kept` is derived directly from `kept_rows.len()` so a
    /// caller cannot transpose `kept` and `total`.
    pub fn to_wire_json<T>(self, kept_rows: &[T]) -> Value {
        let mut record = Map::new();
        record.insert("kept".into(), Value::from(kept_rows.len()));
        record.insert("total".into(), Value::from(self.total));
        if let Some(by) = self.by.wire_name() {
            record.insert("by".into(), Value::String(by.into()));
        }
        Value::Object(record)
    }
}

/// Named inputs for [`response_envelope`]: one bundle so optional wire keys
/// (`plan`, `row_cap`, future riders) extend the struct instead of widening a
/// positional argument list.
#[derive(Debug)]
pub struct ResponseEnvelope<'a> {
    pub columns: &'a [String],
    pub column_types: &'a [String],
    pub rows: Vec<Value>,
    pub stats: Value,
    pub notifications: &'a [Notification],
    pub timings: TimingStampMs,
    pub plan: Option<Value>,
    pub row_cap: Option<RowCapRecord>,
}

/// The wire key of the rows member: the one spelling [`response_envelope`]
/// inserts and [`write_response_envelope`] streams at.
const ROWS_KEY: &str = "rows";

/// [`ResponseEnvelope`] without its rows, for the streamed form
/// ([`write_response_envelope`]): the rows arrive through the writer and an
/// envelope that carries a streamed array has no truncation record, so
/// neither is representable here. [`Self::with_rows`] is the value form.
#[derive(Debug)]
pub struct StreamedResponseEnvelope<'a> {
    pub columns: &'a [String],
    pub column_types: &'a [String],
    pub stats: Value,
    pub notifications: &'a [Notification],
    pub timings: TimingStampMs,
    pub plan: Option<Value>,
}

impl<'a> StreamedResponseEnvelope<'a> {
    /// The value-form input: these members beside `rows`, no row cap.
    pub fn with_rows(self, rows: Vec<Value>) -> ResponseEnvelope<'a> {
        ResponseEnvelope {
            columns: self.columns,
            column_types: self.column_types,
            rows,
            stats: self.stats,
            notifications: self.notifications,
            timings: self.timings,
            plan: self.plan,
            row_cap: None,
        }
    }
}

/// Build the canonical success response envelope (ADR-0491): the one
/// construction every JSON surface renders — the pre-0491 envelope plus
/// the statement's per-phase timing split beside `elapsed_ms`.
///
/// `{ "columns": [...], "columnTypes": [...], "rows": [...], "stats": {...},
/// "notifications": [...], "elapsed_ms": <f64>, "parse_ms": <f64>,
/// "plan_ms": <f64>, "execute_ms": <f64>, "lex_parse_ms": <f64>,
/// "rewrite_ms": <f64>, "lower_ms": <f64>, "result_generation_ms": <f64>,
/// "plan_cache": "<outcome>", "error": null, "plan": {...} | null }`.
/// The `plan` key (LABS-418, ADR-0381) is always present too: the
/// `relate.plan/v1` document, `null` on a plain run.
/// `elapsed_ms` is the engine-reported statement elapsed in wall-clock
/// milliseconds (ADR-0221); `parse_ms`/`plan_ms`/`execute_ms` are its
/// PARSE / PLAN / EXECUTE split (ADR-0491, see [`TimingStampMs`]) — always
/// populated on this path, never null, riding the one `timings` field
/// so a construction site cannot carry the total without its split.
/// `columnTypes` carries the engine-stamped
/// per-column type names (ADR-0224), beside `columns`, same length and order.
/// `notifications` is always present — empty on a plain run, populated by
/// `EXPLAIN`/`PROFILE` (ADR-0363 decision 9) — and its entries are the
/// engine-native objects `super::notification_to_wire_json` emits.
/// When `row_cap` is `Some`, the builder emits `truncated: true` and
/// [`ROW_CAP_KEY`] in one place.
pub fn response_envelope(input: ResponseEnvelope<'_>) -> Value {
    let ResponseEnvelope {
        columns,
        column_types,
        rows,
        stats,
        notifications,
        timings,
        plan,
        row_cap,
    } = input;
    let row_cap_wire = row_cap.map(|cap| cap.to_wire_json(&rows));
    let members = envelope_members(StreamedResponseEnvelope {
        columns,
        column_types,
        stats,
        notifications,
        timings,
        plan,
    });
    let mut obj = members.before_rows;
    obj.insert(ROWS_KEY.into(), Value::Array(rows));
    obj.extend(members.after_rows);
    if let Some(record) = row_cap_wire {
        obj.insert("truncated".into(), Value::Bool(true));
        obj.insert(ROW_CAP_KEY.into(), record);
    }
    Value::Object(obj)
}

/// The canonical envelope's members on either side of its `rows` member,
/// in wire order: the one roster the value form ([`response_envelope`])
/// and the streamed form ([`write_response_envelope`]) both render, so the
/// key set and order are spelled once.
struct EnvelopeMembers {
    before_rows: Map<String, Value>,
    after_rows: Map<String, Value>,
}

fn envelope_members(head: StreamedResponseEnvelope<'_>) -> EnvelopeMembers {
    let mut before_rows = Map::new();
    before_rows.insert(
        "columns".into(),
        Value::Array(
            head.columns
                .iter()
                .map(|c| Value::String(c.clone()))
                .collect(),
        ),
    );
    // ADR-0224: the engine-stamped per-column type names, beside `columns`.
    before_rows.insert(
        "columnTypes".into(),
        Value::Array(
            head.column_types
                .iter()
                .map(|t| Value::String(t.clone()))
                .collect(),
        ),
    );
    let mut after_rows = Map::new();
    after_rows.insert("stats".into(), head.stats);
    // ADR-0363 decision 9: always present, empty on a plain run.
    after_rows.insert(
        notification_keys::NOTIFICATIONS.into(),
        notifications_to_wire_json(head.notifications),
    );
    // ADR-0221: the engine-reported statement elapsed, in milliseconds;
    // ADR-0491: its PARSE / PLAN / EXECUTE split beside it; LABS-1120: the
    // fine sub-split and the plan-cache outcome — the duration keys from
    // the one table both wire forms share, the outcome beside them.
    insert_duration_keys(&mut after_rows, &head.timings);
    after_rows.insert(
        "plan_cache".into(),
        Value::String(head.timings.plan_cache.into()),
    );
    after_rows.insert("error".into(), Value::Null);
    // The structured plan document (LABS-418, ADR-0381): always present,
    // `null` when the statement carried no plan — the same presence policy
    // `notifications` (ADR-0363) and `columnTypes` (ADR-0224) use, owned by
    // the canonical builder. The HTTP surface's Neo4j-shaped envelope has
    // its own builder and its own plan keys.
    after_rows.insert("plan".into(), head.plan.unwrap_or(Value::Null));
    EnvelopeMembers {
        before_rows,
        after_rows,
    }
}

/// Write the canonical success envelope as JSON text, streaming its `rows`
/// member: the bytes are exactly `response_envelope(..).to_string()` for the
/// same rows, but no row tree is ever held.
///
/// The members on either side of `rows` come from the same roster
/// [`response_envelope`] renders; `write_rows` receives the output text
/// positioned inside the array and appends each row's JSON, comma-separated,
/// without the brackets.
pub fn write_response_envelope<E>(
    out: &mut String,
    input: StreamedResponseEnvelope<'_>,
    write_rows: impl FnOnce(&mut String) -> Result<(), E>,
) -> Result<(), E> {
    let members = envelope_members(input);
    out.push('{');
    for (key, value) in &members.before_rows {
        push_member(out, key, value);
        out.push(',');
    }
    push_key(out, ROWS_KEY);
    out.push('[');
    write_rows(out)?;
    out.push(']');
    for (key, value) in &members.after_rows {
        out.push(',');
        push_member(out, key, value);
    }
    out.push('}');
    Ok(())
}

fn push_key(out: &mut String, key: &str) {
    out.push_str(&Value::from(key).to_string());
    out.push(':');
}

fn push_member(out: &mut String, key: &str, value: &Value) {
    push_key(out, key);
    out.push_str(&value.to_string());
}

/// Build the canonical error response envelope: empty `columns`/`rows`, empty
/// `stats`, and the error message string under `error`.
pub fn error_envelope(message: &str) -> Value {
    let mut obj = Map::new();
    obj.insert("columns".into(), Value::Array(Vec::new()));
    obj.insert("rows".into(), Value::Array(Vec::new()));
    obj.insert("stats".into(), Value::Object(Map::new()));
    obj.insert("error".into(), Value::String(message.to_string()));
    Value::Object(obj)
}

/// The wire key of the truncation record (ADR-0403, ADR-0880): the
/// `envelope` key beside `truncated`, one spelling for every surface that
/// emits a capped result's marker.
pub const ROW_CAP_KEY: &str = "rowCap";

/// The wire key of the mutation-counter object (the HTTP Query API v2
/// reply and the CLI envelope): one spelling for every surface that emits
/// the canonical counters.
pub const COUNTERS_KEY: &str = "counters";

/// The wire key of the statement-effect record (ADR-0987): `none`,
/// `attempted` or `applied`, the CLI envelope's spelling.
pub const EFFECT_KEY: &str = "effect";

/// Why a result was cut (ADR-0880): the row cap or the byte budget,
/// whichever bound first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowCapBy {
    /// The row cap bound; the record carries no `by` key.
    Rows,
    /// The byte budget bound; the record carries `"by": "bytes"`.
    Bytes,
}

impl RowCapBy {
    /// The record's `by` spelling; `None` for the row cap, which names none.
    fn wire_name(self) -> Option<&'static str> {
        match self {
            Self::Rows => None,
            Self::Bytes => Some("bytes"),
        }
    }
}

/// The default row cap of an agent-facing result (ADR-0196's figure, carried
/// by ADR-0880): the one spelling the MCP server and the CLI's agent runs
/// both consult.
pub const DEFAULT_MAX_ROWS: usize = 100;
/// The default byte budget of an agent-facing result's rendered rows
/// (ADR-0880): the one spelling beside [`DEFAULT_MAX_ROWS`].
pub const DEFAULT_MAX_BYTES: usize = 64 * 1024;

/// One rendered row's share of the byte budget (ADR-0880): its wire JSON
/// plus the comma that separates it, so the budget bounds the rows array's
/// rendered size. The one accounting both the MCP server and the CLI cut by.
pub fn rendered_row_bytes(row: &Value) -> usize {
    row.to_string().len() + 1
}
