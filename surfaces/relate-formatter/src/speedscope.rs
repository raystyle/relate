//! The speedscope renderer: a `PROFILE` plan tree exported as one
//! speedscope evented-profile JSON document, loadable at
//! <https://www.speedscope.app> (upstream file-format spec: the
//! `$schema` URL below, `shared.frames`, one `evented` profile with
//! `startValue`/`endValue` and `O`/`C` events whose `at` values are
//! non-decreasing and balanced).

use std::io::{self, Write};

use indexmap::IndexMap;
use relate_model::wire::{plan_node_wire, PlanNodeWire};
use relate_model::CypherValue;
use serde_json::{json, Value};

use crate::{Formatter, StatementKind, StatementMeta};

/// The speedscope file-format schema URL, the one speedscope.app itself
/// stamps on its own exports — single-sourced here so the document and
/// the tests share it.
const SCHEMA_URL: &str = "https://www.speedscope.app/file-format-schema.json";

/// The profile name every speedscope export carries.
const PROFILE_NAME: &str = "relate PROFILE";

/// The `exporter` field: the producing program, speedscope's recommended
/// `name@version` shape.
const EXPORTER: &str = concat!("relate@", env!("CARGO_PKG_VERSION"));

impl Formatter {
    /// Speedscope evented-profile rendering: one document with one frame
    /// per plan operator (`"{operator} {id}"`) and one `O` + one `C` event
    /// per operator, `at` values in nanoseconds.
    ///
    /// The plan tree carries per-operator inclusive times only — no
    /// offsets — so the event timeline is an approximation, not a
    /// recording: each parent's interval is its own inclusive time, and
    /// its children are laid out sequentially within it. When the
    /// children's inclusive times sum past the parent's (whole-arm
    /// measurement can double-count shared work), the children's
    /// intervals are scaled down proportionally to fit, so every parent's
    /// interval contains its children's and the event order stays
    /// balanced — the property speedscope's importer requires.
    ///
    /// The mode requires a `PROFILE` tree: every operator must carry the
    /// metric `args` (`Rows`/`TimeNs`/`DbHits`/`MemoryBytes`). A plain
    /// query or an `EXPLAIN` tree (no metrics) is an error — there are no
    /// per-operator times to export, and an empty profile would misrepresent
    /// the run.
    pub(crate) fn format_speedscope(
        &self,
        w: &mut dyn Write,
        _columns: &[String],
        _rows: &[IndexMap<String, CypherValue>],
        meta: StatementMeta<'_>,
    ) -> io::Result<()> {
        let plan = match &meta.kind {
            StatementKind::Plain { .. } => {
                return Err(no_profile_times("the statement carries no plan tree"));
            }
            StatementKind::Explain(_) => {
                return Err(no_profile_times("an operator carries no PROFILE metrics"));
            }
            StatementKind::Profile { plan, .. } => &plan.tree,
        };
        let doc = speedscope_document(plan)?;
        // Compact one-line JSON, like `jsonl`/`envelope`: the document is
        // machine-consumed (imported into speedscope), not read at a
        // terminal.
        let mut line = serde_json::to_string(&doc).map_err(io::Error::other)?;
        line.push('\n');
        w.write_all(line.as_bytes())
    }
}

/// The one "no PROFILE times" error — a single message policy for both
/// shapes (no plan tree at all, and a tree whose operators carry no
/// metrics), so the two arms cannot drift apart.
fn no_profile_times(why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "speedscope mode requires a PROFILE statement: per-operator \
             times are what it exports ({why})"
        ),
    )
}

/// One validated, timed operator of the speedscope export: its frame name,
/// its effective nanosecond span (own `time_ns`, or the sum of its executed
/// children's effective spans when own `time_ns` is zero — e.g. an operator
/// folded into its child so the flame graph wraps the child's work instead
/// of collapsing it to zero width), and its executed children. Built in one
/// bottom-up pass so every executed operator is validated for PROFILE
/// metrics once and the wire map is parsed once per operator.
struct TimedNode {
    frame_name: String,
    time_ns: i64,
    children: Vec<TimedNode>,
}

fn collect_timed(node: &PlanNodeWire<'_>) -> io::Result<TimedNode> {
    let own_time = node
        .metrics()
        .ok_or_else(|| no_profile_times("an operator carries no PROFILE metrics"))?
        .time_ns;
    // A fused virtual child is a display-only breakdown step: its measured
    // pair is a phase of this parent's clause totals, so `executed_children`
    // skips it rather than laying it out a second time.
    let children = node
        .executed_children()
        .map(|child| collect_timed(&child))
        .collect::<io::Result<Vec<_>>>()?;
    let time_ns = if own_time > 0 {
        own_time
    } else {
        children
            .iter()
            .fold(0i64, |acc, child| acc.saturating_add(child.time_ns))
    };
    Ok(TimedNode {
        frame_name: format!("{} {}", node.operator_type, node.id),
        time_ns,
        children,
    })
}

/// Build the full speedscope file-format document from a PROFILE plan
/// tree: `shared.frames` (one per operator, DFS order) and one `evented`
/// profile whose `events` open and close every frame.
fn speedscope_document(plan: &CypherValue) -> io::Result<Value> {
    let root = collect_timed(&plan_node_wire(plan))?;
    let mut frames: Vec<String> = Vec::new();
    let mut events: Vec<Value> = Vec::new();
    walk_events(&root, 0, root.time_ns, &mut frames, &mut events);
    Ok(json!({
        "$schema": SCHEMA_URL,
        "shared": { "frames": frames.iter().map(|name| json!({ "name": name })).collect::<Vec<_>>() },
        "profiles": [{
            "type": "evented",
            "name": PROFILE_NAME,
            "unit": "nanoseconds",
            "startValue": 0,
            "endValue": root.time_ns,
            "events": events,
        }],
        "exporter": EXPORTER,
    }))
}

/// Append the `O`/`C` events of one operator (and, recursively, its
/// children) to `events`, registering the operator's frame in `frames`.
/// The operator's interval is `[start, start + duration]`; children are
/// laid out sequentially inside it (scaled down to fit when their
/// inclusive times sum past it — see [`Formatter::format_speedscope`]).
fn walk_events(
    node: &TimedNode,
    start: i64,
    duration: i64,
    frames: &mut Vec<String>,
    events: &mut Vec<Value>,
) {
    let frame = frames.len();
    frames.push(node.frame_name.clone());
    events.push(json!({ "type": "O", "frame": frame, "at": start }));
    let child_times: Vec<i64> = node.children.iter().map(|child| child.time_ns).collect();
    for (child, (child_start, child_span)) in
        node.children
            .iter()
            .zip(laid_out_children(&child_times, start, duration))
    {
        walk_events(child, child_start, child_span, frames, events);
    }
    events.push(json!({ "type": "C", "frame": frame, "at": start + duration }));
}

/// The children's `(start, duration)` intervals inside a parent's
/// `[start, start + duration]`: sequential, each child keeping its own
/// inclusive time, except when the children's times sum past the parent's
/// — then each child gets `child_time * duration / total` (the last child
/// the remainder, so the intervals always tile the parent's exactly and
/// the event order stays balanced).
fn laid_out_children(child_times: &[i64], start: i64, duration: i64) -> Vec<(i64, i64)> {
    let total: i64 = child_times.iter().sum();
    let mut laid: Vec<(i64, i64)> = Vec::with_capacity(child_times.len());
    let mut cursor = start;
    for (i, &child_time) in child_times.iter().enumerate() {
        let last = i + 1 == child_times.len();
        let span = if total <= duration {
            child_time
        } else if last {
            // The remainder of the parent's interval, whatever the raw
            // proportion rounds to — the tiling rule, not a second policy.
            duration.saturating_sub(cursor - start)
        } else {
            child_time.saturating_mul(duration) / total
        };
        laid.push((cursor, span));
        cursor += span;
    }
    laid
}
