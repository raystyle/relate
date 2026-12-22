//! The TOON renderer (ADR-0239): one `rows[N]{col,…}:` header plus one
//! comma-separated line per row.

use std::io::{self, Write};

use indexmap::IndexMap;
use relate_model::wire;
use relate_model::CypherValue;

use crate::{cell, Formatter, PlanMember, StatementMeta};

impl Formatter {
    /// TOON tabular-array rendering (ADR-0239): one header line
    /// `rows[N]{col1,col2,…}:` then N two-space-indented lines of
    /// comma-separated values. Scalars print bare (strings only when they
    /// are TOON-safe; non-finite floats as their `"NaN"`/`"Infinity"`/`"-Infinity"`
    /// JSON strings, like the other machine modes); nested values print as
    /// inline compact JSON — the same projection `jsonl` uses. The column
    /// list is structural, so `headers` does not apply.
    ///
    /// A plan-carrying statement (ADR-0345) renders the structured plan
    /// tree as one `plan:` entry with the tree beneath it, rendered by this
    /// module's own nested-value rule (inline compact JSON) — the tree
    /// itself, not the pre-rendered prose. The complete notification list
    /// (ADR-0363 decision 9) follows as one `notifications:` entry beside
    /// `plan:`, the same nested-value rule.
    pub(crate) fn format_toon(
        &self,
        w: &mut dyn Write,
        columns: &[String],
        rows: &[IndexMap<String, CypherValue>],
        meta: StatementMeta<'_>,
    ) -> std::io::Result<()> {
        // The rows block first, then the plan block (LABS-373): a PROFILE
        // run keeps its data in the TOON document; an EXPLAIN run has no
        // columns (ADR-0359), so only the plan block prints.
        if !columns.is_empty() {
            let cols: Vec<String> = columns
                .iter()
                .map(|c| toon_token(c))
                .collect::<io::Result<_>>()?;
            writeln!(w, "rows[{}]{{{}}}:", rows.len(), cols.join(","))?;
            for row in rows {
                let vals: Vec<String> = columns
                    .iter()
                    .map(|col| toon_value(cell(row, col)))
                    .collect::<io::Result<_>>()?;
                writeln!(w, "  {}", vals.join(","))?;
            }
        }
        if let Some(view) = meta.plan() {
            for (key, member) in view.members(meta.outcome.query_type) {
                let value = match member {
                    PlanMember::Plan(wire) => toon_value(wire),
                    PlanMember::Notifications(notes) => {
                        serde_json::to_string(&wire::notifications_to_wire_json(notes))
                            .map_err(io::Error::other)
                    }
                    PlanMember::QueryType(qt) => toon_token(qt),
                };
                entry(w, key, value)?;
            }
        } else if !meta.notifications().is_empty() {
            entry(
                w,
                wire::notification_keys::NOTIFICATIONS,
                serde_json::to_string(&wire::notifications_to_wire_json(meta.notifications()))
                    .map_err(io::Error::other),
            )?;
        }
        if let Some(cap) = meta.row_cap() {
            entry(
                w,
                relate_model::wire::ROW_CAP_KEY,
                serde_json::to_string(&cap.to_wire_json(wire::reported_rows(columns, rows)))
                    .map_err(io::Error::other),
            )?;
        }
        // LABS-1120: the timing block as terminal entries — `timings:`
        // with the same nested object every machine mode carries (TOON's
        // nested-value rule: inline compact JSON), and the plan-cache
        // outcome beside it as a bare TOON token.
        if let Some(timings) = meta.timings {
            entry(
                w,
                crate::TIMINGS_KEY,
                serde_json::to_string(&timings.to_timings_json()).map_err(io::Error::other),
            )?;
            entry(w, crate::PLAN_CACHE_KEY, toon_token(timings.plan_cache))?;
        }
        Ok(())
    }
}

/// One TOON entry — the `key:` line plus its two-space-indented value
/// line, the emit pair this module's six entries share (the
/// `write_json_line` shape of the json family), spelled once so no entry
/// can drift on indentation or error mapping. The value resolves first: a
/// failed serialization emits no half-written `key:` line.
fn entry(w: &mut dyn Write, key: &str, value: io::Result<String>) -> io::Result<()> {
    let value = value?;
    writeln!(w, "{key}:")?;
    writeln!(w, "  {value}")
}

/// One TOON cell (ADR-0239): scalars bare, nested values inline compact JSON
/// (the wire-encoder projection, ADR-0367), strings through [`toon_token`].
/// Serialization failures surface as `io::Error`, like every other mode.
fn toon_value(val: &CypherValue) -> io::Result<String> {
    // The token policy discriminates on the typed variant (never the
    // derived wire JSON's shape): strings AND the temporal scalars — whose
    // Display is their wire form, e.g. 2024-03-14T07:30:00Z — render as
    // bare TOON tokens (ADR-0239's scalars-bare contract), everything else
    // projects through the one wire encoder.
    match val {
        CypherValue::Str(s) => toon_token(s),
        // The bare-token scalars — the temporals and a UUID — render
        // through their Display, each of which is its wire form
        // (ADR-0239's scalars-bare contract; the one enumeration is the
        // model's `is_wire_scalar`).
        scalar if scalar.is_wire_scalar() => toon_token(&scalar.to_string()),
        other => serde_json::to_string(&wire::value_to_wire_json(other)).map_err(io::Error::other),
    }
}

/// A bare TOON token when `s` needs no quoting, else the JSON-quoted form.
/// Quoting is required for the empty string, a token containing a structural
/// character (`,` `"` `\` or any unsafe output character — the shared
/// [`relate_core::is_unsafe_output_char`] policy, so a raw bidi override
/// never reaches machine-readable output bare), leading/trailing whitespace,
/// or a token that would re-read as a number, boolean, or null.
fn toon_token(s: &str) -> io::Result<String> {
    let ambiguous = s.parse::<f64>().is_ok() || matches!(s, "true" | "false" | "null");
    let safe = !s.is_empty()
        && !ambiguous
        && s.trim() == s
        && !s
            .chars()
            .any(|c| matches!(c, ',' | '"' | '\\') || relate_core::is_unsafe_output_char(c));
    if safe {
        Ok(s.to_string())
    } else {
        serde_json::to_string(s).map_err(io::Error::other)
    }
}
