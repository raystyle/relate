//! The JSON family: `json` (pretty or compact, ADR-0240), `jsonl`, and the
//! `envelope` mode (ADR-0195/ADR-0224), all over the one canonical row
//! projection ([`wire::rows_for_result`]).

use std::io::{self, Write};

use indexmap::IndexMap;
use relate_model::wire;
use relate_model::CypherValue;

use crate::{Formatter, PlanMember, PlanPresentation, StatementMeta};

impl Formatter {
    pub(crate) fn format_json(
        &self,
        w: &mut dyn Write,
        columns: &[String],
        rows: &[IndexMap<String, CypherValue>],
        meta: StatementMeta<'_>,
    ) -> std::io::Result<()> {
        let wire_rows = wire::rows_for_result(columns, rows);
        let mut riders = serde_json::Map::new();
        if let Some(view) = meta.plan() {
            riders.extend(plan_json(view, meta.outcome.query_type));
        } else if !meta.notifications().is_empty() {
            riders.insert(
                wire::notification_keys::NOTIFICATIONS.to_string(),
                wire::notifications_to_wire_json(meta.notifications()),
            );
        }
        if let Some(cap) = meta.row_cap() {
            riders.insert(
                relate_model::wire::ROW_CAP_KEY.to_string(),
                cap.to_wire_json(&wire_rows),
            );
        }
        if let Some(timings) = meta.timings {
            for (key, value) in timing_members(&timings) {
                riders.insert(key.to_string(), value);
            }
        }
        let data = serde_json::Value::Array(wire_rows);
        let output = if !meta.kind.carries_rows() {
            serde_json::Value::Object(riders)
        } else if riders.is_empty() {
            data
        } else {
            let mut wrapped = serde_json::Map::with_capacity(riders.len() + 1);
            wrapped.insert("data".to_string(), data);
            wrapped.extend(riders);
            serde_json::Value::Object(wrapped)
        };
        let json = if self.pretty {
            serde_json::to_string_pretty(&output).map_err(io::Error::other)?
        } else {
            serde_json::to_string(&output).map_err(io::Error::other)?
        };
        writeln!(w, "{json}")?;
        Ok(())
    }

    pub(crate) fn format_jsonl(
        &self,
        w: &mut dyn Write,
        columns: &[String],
        rows: &[IndexMap<String, CypherValue>],
        meta: StatementMeta<'_>,
    ) -> std::io::Result<()> {
        let wire_rows = wire::rows_for_result(columns, rows);
        for row in &wire_rows {
            write_json_line(w, row)?;
        }
        if let Some(view) = meta.plan() {
            write_json_line(
                w,
                &serde_json::Value::Object(plan_json(view, meta.outcome.query_type)),
            )?;
        } else if !meta.notifications().is_empty() {
            write_json_line(
                w,
                &serde_json::json!({
                    wire::notification_keys::NOTIFICATIONS:
                        wire::notifications_to_wire_json(meta.notifications())
                }),
            )?;
        }
        if let Some(cap) = meta.row_cap() {
            write_json_line(
                w,
                &serde_json::json!({
                    relate_model::wire::ROW_CAP_KEY: cap.to_wire_json(&wire_rows)
                }),
            )?;
        }
        if let Some(timings) = meta.timings.filter(|_| self.render_timings) {
            let mut line = serde_json::Map::new();
            for (key, value) in timing_members(&timings) {
                line.insert(key.to_string(), value);
            }
            write_json_line(w, &serde_json::Value::Object(line))?;
        }
        Ok(())
    }

    pub(crate) fn format_envelope(
        &self,
        w: &mut dyn Write,
        columns: &[String],
        rows: &[IndexMap<String, CypherValue>],
        meta: StatementMeta<'_>,
    ) -> std::io::Result<()> {
        debug_assert_eq!(
            columns.len(),
            meta.column_types.len(),
            "ADR-0224: one engine-stamped type name per column"
        );
        let mut envelope = serde_json::Map::new();
        envelope.insert("columns".to_string(), serde_json::json!(columns));
        envelope.insert(
            "columnTypes".to_string(),
            serde_json::json!(meta.column_types),
        );
        let wire_rows = wire::rows_for_result(columns, rows);
        let row_cap_wire = meta.row_cap().map(|cap| cap.to_wire_json(&wire_rows));
        envelope.insert("rows".to_string(), serde_json::Value::Array(wire_rows));
        envelope.insert(
            "truncated".to_string(),
            serde_json::Value::Bool(row_cap_wire.is_some()),
        );
        if let Some(record) = row_cap_wire {
            envelope.insert(relate_model::wire::ROW_CAP_KEY.to_string(), record);
        }
        if let Some(view) = meta.plan() {
            envelope.extend(plan_json(view, meta.outcome.query_type));
        } else {
            envelope.insert(
                wire::notification_keys::NOTIFICATIONS.to_string(),
                wire::notifications_to_wire_json(meta.notifications()),
            );
            // A plan result's `queryType` rides `plan_json`; this is the
            // only other writer, so the key has one producer per result.
            envelope.insert(
                crate::QUERY_TYPE_KEY.to_string(),
                serde_json::json!(meta.outcome.query_type.as_str()),
            );
        }
        for (key, value) in outcome_members(&meta.outcome) {
            envelope.insert(key.to_string(), value);
        }
        if let Some(timings) = meta.timings {
            for (key, value) in timing_members(&timings) {
                envelope.insert(key.to_string(), value);
            }
        }
        let json = serde_json::to_string(&serde_json::Value::Object(envelope))
            .map_err(io::Error::other)?;
        writeln!(w, "{json}")?;
        Ok(())
    }
}

/// The LABS-1120 timing rider's two members: one keyed `timings` object
/// (the model's one builder — the same nested form the HTTP v2 envelope
/// carries) with the `planCache` outcome beside it. One spelling for every
/// JSON-family emit site — `json`'s rider, `jsonl`'s terminal line,
/// `envelope`'s keys — so the pair cannot drift between the modes (found
/// in review). Toon renders the same two facts in its own entry form, the
/// per-mode rendering rule `rowCap` also follows.
fn timing_members(
    timings: &relate_model::wire::TimingStampMs,
) -> [(&'static str, serde_json::Value); 2] {
    [
        (crate::TIMINGS_KEY, timings.to_timings_json()),
        (crate::PLAN_CACHE_KEY, serde_json::json!(timings.plan_cache)),
    ]
}

/// The executed result's facts the envelope reports beside its rows
/// (ADR-0987): the canonical counters and the effect record. The result's
/// `queryType` is the third fact; it rides the plan members when there is
/// a plan and the envelope's own insert otherwise.
fn outcome_members(outcome: &crate::StatementOutcome) -> [(&'static str, serde_json::Value); 2] {
    [
        (
            wire::COUNTERS_KEY,
            wire::stats_to_wire_json(&relate::query_stats_to_wire(&outcome.stats)),
        ),
        (wire::EFFECT_KEY, serde_json::json!(outcome.effect.as_str())),
    ]
}

fn plan_json(
    view: &PlanPresentation<'_>,
    query_type: relate::QueryType,
) -> serde_json::Map<String, serde_json::Value> {
    view.members(query_type)
        .into_iter()
        .map(|(key, member)| {
            let value = match member {
                PlanMember::Plan(wire) => wire::value_to_wire_json(wire),
                PlanMember::Notifications(notes) => wire::notifications_to_wire_json(notes),
                PlanMember::QueryType(qt) => serde_json::Value::String(qt.to_string()),
            };
            (key.to_string(), value)
        })
        .collect()
}

/// One compact JSON value as one output line — the `jsonl` rows', the plan
/// line's and ADR-0403's terminal record's emit pair (serialize, map the
/// serde error, write the line), spelled once.
fn write_json_line(w: &mut dyn Write, value: &serde_json::Value) -> std::io::Result<()> {
    let json = serde_json::to_string(value).map_err(io::Error::other)?;
    writeln!(w, "{json}")
}
