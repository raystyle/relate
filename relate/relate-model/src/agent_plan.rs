//! The agent-native plan projection (`relate.plan/v1`, LABS-370): the
//! engine's plan wire form projected onto the stable, snake_case schema
//! our own bindings hand out — real numbers, no `args` nesting, warnings
//! carrying the engine's remedy-bearing notifications.
//!
//! This is *our* API dialect, deliberately distinct from the Neo4j-facing
//! projection the Bolt and HTTP surfaces emit (ADR-0357, ADR-0365), which
//! mirrors Neo4j's own node shape for its tooling. Both read the same
//! engine wire form through the one typed accessor
//! ([`plan_node_wire`](crate::wire::plan_node_wire)); neither re-matches
//! the raw map.
//!
//! Schema stability: the document carries its `schema` identifier
//! (`relate.plan/v1`); a breaking shape change bumps the version and
//! ships its own ADR. Fields are added, never renamed in place.

use serde_json::{json, Map, Value};

use super::notification_wire::notification_fields;
use crate::wire::Notification;
use crate::wire::{plan_node_wire, PlanMetricsWire, PlanNodeRole, PlanNodeWire};
use crate::CypherValue;

/// The schema identifier every projected document carries.
pub const SCHEMA: &str = "relate.plan/v1";

/// Project a plan wire tree (the engine's `PlanNode::to_value()` form)
/// into the agent-native document, as a `serde_json::Value` — the surface
/// serializes it, exactly as it does the sibling wire documents
/// (`stats_to_wire_json`, `notifications_to_wire_json`).
///
/// `statement` is the planned statement as echoed (`None` for a
/// hand-built tree); `notifications` is the result's remedy-bearing
/// notification list (ADR-0363), joined into each node's `warnings` by the
/// operator id the engine stamps — so an agent reads the diagnosis and the
/// action beside it. `profiled` is derived from the walked tree itself —
/// any node carrying runtime metrics makes it a `PROFILE` tree — so the
/// top-level flag can never contradict the per-node `actual` objects.
///
/// # Panics
///
/// Panics when the value is not a plan wire tree — the same contract
/// [`plan_node_wire`] enforces (a wire break is an engine bug, never
/// silently dropped) — and when an operator-scoped notification stamps an
/// id no walked node carries, so a warning can never vanish from the
/// document.
pub fn plan_document(
    tree: &CypherValue,
    statement: Option<&str>,
    notifications: &[Notification],
) -> Value {
    // The subtree totals, one pass over the tree (the one map every
    // node's `total_time_ms` reads — the same spelling the table's walk
    // uses, never a second fold).
    let totals = crate::wire::plan_subtree_totals(tree);
    // The flat notification list, indexed by operator id in one pass: each
    // node's `warnings` is then a lookup, never a re-scan of the whole list
    // per node.
    let warnings_by_operator = operator_warnings(notifications);
    let operator_scoped = warnings_by_operator.values().map(Vec::len).sum::<usize>();
    // The one walk: `node_json` validates each node once (through the
    // typed accessor) and reports whether its subtree carries runtime
    // metrics, which is exactly `profiled` — never a second pass and never
    // a caller-supplied flag that could disagree with the `actual` objects.
    // It also counts the notifications that joined a node.
    let root_wire = plan_node_wire(tree);
    let statement_peak_working_set_bytes = root_wire.statement_peak_working_set_bytes;
    let NodeProjection {
        json: root,
        profiled,
        joined,
    } = node_json(&root_wire, &totals, &warnings_by_operator);
    // Every operator-scoped notification belongs to a node of the walked
    // tree; a stamp that matches no node (or matches two) is a
    // wire-contract break that fails loudly, never a warning silently
    // dropped from the document.
    assert_eq!(
        joined, operator_scoped,
        "every operator-scoped notification joins exactly one plan node (ADR-0363, ADR-0381): \
         {operator_scoped} stamped, {joined} joined"
    );
    let mut doc = serde_json::Map::new();
    doc.insert("schema".to_string(), json!(SCHEMA));
    doc.insert("profiled".to_string(), json!(profiled));
    doc.insert("statement".to_string(), json!(statement));
    if let Some(peak) = statement_peak_working_set_bytes {
        doc.insert("statement_peak_working_set_bytes".to_string(), json!(peak));
    }
    doc.insert("root".to_string(), root);
    Value::Object(doc)
}

/// The flat notification list grouped by the operator id each entry
/// stamps — built in one pass, the index every node's `warnings` lookup
/// reads. Statement-scoped entries (no operator id) have no node to join.
fn operator_warnings(notifications: &[Notification]) -> crate::IndexMap<usize, Vec<&Notification>> {
    let mut by_operator: crate::IndexMap<usize, Vec<&Notification>> = crate::IndexMap::new();
    for notification in notifications {
        if let Some(operator_id) = notification.operator_id() {
            by_operator
                .entry(operator_id)
                .or_default()
                .push(notification);
        }
    }
    by_operator
}

/// What one walk of a node's subtree reports: the node's document, whether
/// the subtree carries runtime metrics (the fact `profiled` is derived
/// from) and how many notifications joined a node of the subtree.
struct NodeProjection {
    json: Value,
    profiled: bool,
    joined: usize,
}

/// One operator node's document: the display facts, the estimate, the
/// runtime metrics when the tree is profiled, the typed warnings, and the
/// children — each read from the validated typed view, never a raw match.
/// One node's document plus whether its subtree carries runtime metrics
/// (the fact `profiled` is derived from, reported by the same walk) and the
/// count of notifications that joined a node of its subtree.
fn node_json(
    node: &PlanNodeWire<'_>,
    totals: &crate::IndexMap<i64, i64>,
    warnings_by_operator: &crate::IndexMap<usize, Vec<&Notification>>,
) -> NodeProjection {
    let mut profiled = false;
    let mut joined = 0;
    let mut children = Vec::with_capacity(node.children.len());
    for child in node.children {
        let walked = node_json(&plan_node_wire(child), totals, warnings_by_operator);
        profiled |= walked.profiled;
        joined += walked.joined;
        children.push(walked.json);
    }
    let mut out = Map::new();
    out.insert("operator".to_string(), json!(node.operator_type));
    out.insert("details".to_string(), json!(node.details));
    out.insert(
        "identifiers".to_string(),
        Value::Array(node.identifiers.iter().map(|name| json!(name)).collect()),
    );
    out.insert(
        "estimated_rows".to_string(),
        json!(node.estimate.map(|e| e.rows)),
    );
    out.insert(
        "estimate_provenance".to_string(),
        json!(node.estimate.map(|e| e.provenance.as_str())),
    );
    profiled |= insert_role_fields(&mut out, node, totals);
    out.insert("children".to_string(), Value::Array(children));
    // The operator's warnings: the remedy-bearing notifications raised for
    // it (ADR-0363), looked up by the operator id the engine stamps — the
    // diagnosis and the actionable remedy beside it, which is what makes
    // the document agent-actionable. Each warning is the canonical
    // notification projection minus the join key the node already scopes,
    // so the two spellings cannot drift. Always present, `[]` when none:
    // one absence spelling in the document.
    //
    // The id is widened once, through the typed accessor: a malformed id
    // fails there even when the result carries no notification to join.
    let operator_id = node.operator_id();
    let warnings = warnings_by_operator
        .get(&operator_id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    joined += warnings.len();
    out.insert(
        "warnings".to_string(),
        Value::Array(
            warnings
                .iter()
                .map(|notification| Value::Object(notification_fields(notification)))
                .collect(),
        ),
    );
    NodeProjection {
        json: Value::Object(out),
        profiled,
        joined,
    }
}

fn insert_role_fields(
    out: &mut Map<String, Value>,
    node: &PlanNodeWire<'_>,
    totals: &crate::IndexMap<i64, i64>,
) -> bool {
    out.insert("actual".to_string(), Value::Null);
    out.insert("fused_into".to_string(), Value::Null);
    out.insert("fused_metrics".to_string(), Value::Null);
    out.insert("body_of".to_string(), Value::Null);
    match &node.role {
        PlanNodeRole::Executed {
            metrics: Some(metrics),
        } => {
            let facts = crate::wire::profiled_facts(metrics.as_ref().clone(), totals, node.id);
            out.insert(
                "actual".to_string(),
                actual_json(&facts.metrics, facts.total_time_ns, node.input_rows()),
            );
            true
        }
        PlanNodeRole::Executed { metrics: None } => false,
        PlanNodeRole::FusedChild(fused) => {
            out.insert("fused_into".to_string(), json!(fused.parent));
            if let Some(m) = fused.metrics {
                out.insert("fused_metrics".to_string(), fused_metrics_json(&m));
            }
            false
        }
        PlanNodeRole::BatchedBody { parent } => {
            out.insert("body_of".to_string(), json!(parent));
            false
        }
    }
}

fn fused_metrics_json(m: &crate::wire::PlanFusedMetricsWire) -> Value {
    json!({
        "seek_ms": crate::wire::time_ns_ms(m.seek_ns),
        "node_reads": m.node_reads,
    })
}

/// The runtime metrics of a profiled node: rows, the operator's own time
/// in milliseconds (through the wire's one conversion), the subtree total
/// of that time (cumulative vs self — the node plus every descendant, the
/// cost of the sub-pipeline it heads), store accesses, the read-kind mix,
/// and the walk's chosen start when the operator walked one.
fn actual_json(metrics: &PlanMetricsWire, subtree_ns: i64, loops: Option<u64>) -> Value {
    let mut out = Map::new();
    out.insert("rows".to_string(), json!(metrics.rows));
    out.insert(
        "time_ms".to_string(),
        json!(crate::wire::time_ns_ms(metrics.time_ns)),
    );
    out.insert(
        "total_time_ms".to_string(),
        json!(crate::wire::time_ns_ms(subtree_ns)),
    );
    out.insert("db_hits".to_string(), json!(metrics.db_hits));
    // LABS-448: the phase times behind the read kinds — the seek (the
    // candidate resolution and admission `node_reads` counts) and the walk
    // (the relationship traversal `hops`/`neighbor_walks` count),
    // inclusive of a multi-element pattern's nested phases. The kinds
    // themselves stay where they are; the phases add only the time
    // attribution, never a second spelling of a count.
    out.insert(
        "seek_ms".to_string(),
        json!(crate::wire::time_ns_ms(metrics.phases.seek_ns)),
    );
    out.insert(
        "walk_ms".to_string(),
        json!(crate::wire::time_ns_ms(metrics.phases.walk_ns)),
    );
    // LABS-448: the arm's iteration count — always present, `null` when
    // the node has no input child (the seed row), the one absence
    // spelling the document uses.
    out.insert("loops".to_string(), json!(loops));
    out.insert("memory_bytes".to_string(), json!(metrics.memory_bytes));
    // ADR-0463: expression allocation bytes, beside the row-materialization
    // bytes — the two allocation facts PROFILE reports separately.
    out.insert(
        "expression_built_bytes".to_string(),
        json!(metrics.expression_built_bytes),
    );
    if let Some(peak) = metrics.nonzero_peak_working_set_bytes() {
        out.insert("peak_working_set_bytes".to_string(), json!(peak));
    }
    out.insert("hops".to_string(), json!(metrics.reads.hops));
    out.insert(
        "neighbor_walks".to_string(),
        json!(metrics.reads.neighbor_walks),
    );
    out.insert("node_reads".to_string(), json!(metrics.reads.node_reads));
    // ADR-0468 (LABS-359): whether the operator ran the batch
    // scan/filter/project chain over `Chunk` — always present, `false`
    // on every operator the chain declined, so a consumer never faces a
    // missing-key rule.
    out.insert("batched".to_string(), json!(metrics.batched));
    // LABS-645: the batch filter's zone skips — always present, `0` on
    // every operator that skipped nothing, the same never-missing-key
    // rule.
    out.insert("zone_skips".to_string(), json!(metrics.zone_skips));
    let frontier = actual_frontier(metrics);
    out.insert("frontier".to_string(), frontier.counters);
    out.insert("frontier_decline".to_string(), frontier.decline);
    if let Some(memo) = actual_memo(metrics) {
        out.insert("memo".to_string(), memo);
    }
    if let Some(in_tx) = actual_in_tx(metrics) {
        out.insert("in_tx".to_string(), in_tx);
    }
    insert_operator_counters(&mut out, metrics);
    let walk = actual_start_kernel(metrics);
    out.insert("start".to_string(), walk.start);
    out.insert("kernel".to_string(), walk.kernel);
    Value::Object(out)
}

/// ADR-0478: the frontier family's run counters — always present as the
/// nested set, all zeros on every operator the family declined, the
/// document's never-missing-key rule. The NFA rung's own facts ride the
/// same object (ADR-0516): the cells, the rule memo's hits and misses,
/// the admission asks by verdict, and the budget fraction the rule's work
/// spent. The run-time decline is always present too, `null` when the rung
/// never declined.
fn actual_frontier(metrics: &PlanMetricsWire) -> ActualFrontier {
    let group = json!({
        "edge_visits": metrics.frontier.edge_visits,
        "levels": metrics.frontier.levels,
        "endpoints": metrics.frontier.endpoints,
        "cells": metrics.frontier.cells,
        "memo_hits": metrics.frontier.memo_hits,
        "memo_misses": metrics.frontier.memo_misses,
        "representative_proofs": metrics.frontier.representative_proofs,
        "search_proven": metrics.frontier.search_proven,
        "search_disproven": metrics.frontier.search_disproven,
        "declined_exhausted": metrics.frontier.declined_exhausted,
        "budget_fraction": metrics.frontier.budget_fraction,
    });
    ActualFrontier {
        counters: group,
        decline: json!(metrics.frontier_decline),
    }
}

/// The frontier group's two document entries, named so the pairing is the
/// type's rather than the call site's destructuring order.
struct ActualFrontier {
    counters: Value,
    decline: Value,
}

/// ADR-0654: the expression-memo counters — unlike the always-present
/// groups, present only when a memo was probed on the node (the plan
/// wire's presence-only rule), so a memo-free plan carries no `memo` key.
/// `bytes` is the memo tables' allocation, never part of `memory_bytes`;
/// `kinds` is non-empty on the root only.
fn actual_memo(metrics: &PlanMetricsWire) -> Option<Value> {
    let memo = metrics.memo?;
    let mut group = json!({
        "probes": memo.probes,
        "hits": memo.hits,
        "inserts": memo.inserts,
        "refused": memo.refused,
        "bytes": memo.bytes,
        "disabled_count": memo.disabled_count,
    });
    if !memo.kinds.is_empty() {
        group["kinds"] = json!(memo.kinds.names().collect::<Vec<_>>());
    }
    Some(group)
}

/// REL8-2047: the `CALL { … } IN TRANSACTIONS` batch facts — present only
/// when the arm ran batches (the memo group's presence-only rule), so a
/// plan with no batched call carries no `in_tx` key.
fn actual_in_tx(metrics: &PlanMetricsWire) -> Option<Value> {
    if !metrics.intx.ran() {
        return None;
    }
    let intx = &metrics.intx;
    Some(json!({
        "batches": intx.batches,
        "committed": intx.committed,
        "rolled_back": intx.rolled_back,
        "peak_input_rows_bytes": intx.peak_input_rows_bytes,
        "peak_output_rows_bytes": intx.peak_output_rows_bytes,
        "peak_scratch_bytes": intx.peak_scratch_bytes,
        "peak_wal_bytes": intx.peak_wal_bytes,
    }))
}

/// The operator-specific counter groups, each present only when its
/// operator ran on the node (the memo and `in_tx` presence rule, one
/// `ran()` per wire group): the vector scans by serving path (ADR-0705,
/// ADR-0424), the fulltext scans' work facts and the `COMBINE` clause's
/// per-source records (ADR-0897), the bound-both-ends ExpandInto probes,
/// and the HashJoin / SemiMasker SIP facts. A node that ran none carries
/// none of the five keys.
fn insert_operator_counters(out: &mut Map<String, Value>, metrics: &PlanMetricsWire) {
    let (scan, probe, join) = (metrics.vector_scan, metrics.expand_into, metrics.hash_join);
    let text = metrics.fulltext_scan;
    let groups = [
        ("vector_scan", scan.ran(), vector_scan_json(&scan)),
        ("fulltext_scan", text.ran(), fulltext_scan_json(&text)),
        (
            "combine",
            metrics.combine.ran(),
            combine_json(&metrics.combine),
        ),
        (
            "expand_into",
            probe.ran(),
            json!({"probes": probe.probes, "reversed": probe.reversed}),
        ),
        (
            "hash_join",
            join.ran(),
            json!({
                "build_rows": join.build_rows,
                "probe_rows": join.probe_rows,
                "semi_mask_rejected": join.semi_mask_rejected,
            }),
        ),
    ];
    for (key, ran, group) in groups {
        if ran {
            out.insert(key.to_string(), group);
        }
    }
}

/// The `vector_scan` object — the one spelling the operator-level group
/// and a COMBINE source entry share.
fn vector_scan_json(scan: &crate::wire::PlanVectorScanWire) -> Value {
    json!({
        "value_scan": scan.value_scan,
        "companion": scan.companion,
        "filter_first": scan.filter_first,
    })
}

/// The `fulltext_scan` object (ADR-0897 §9), shared the same way.
/// `corpus_built` is derived: the sum of the three build outcomes
/// (ADR-0930), kept so a reader of the earlier key set is unaffected.
fn fulltext_scan_json(scan: &crate::wire::PlanFulltextScanWire) -> Value {
    json!({
        "postings_read": scan.postings_read,
        "docs_scored": scan.docs_scored,
        "corpus_warm": scan.corpus_warm,
        "corpus_built": scan.corpus_builds(),
        "corpus_cold": scan.corpus_cold,
        "corpus_rebuilt": scan.corpus_rebuilt,
        "corpus_statement_built": scan.corpus_statement_built,
        "corpus_delta": scan.corpus_delta,
        "corpus_documents": scan.corpus_documents,
        "build_enumerate_ms": crate::wire::time_ns_ms(crate::wire::metric_i64(u128::from(scan.build_enumerate_ns))),
        "build_read_tokenize_ms": crate::wire::time_ns_ms(crate::wire::metric_i64(u128::from(scan.build_read_tokenize_ns))),
        "build_assemble_ms": crate::wire::time_ns_ms(crate::wire::metric_i64(u128::from(scan.build_assemble_ns))),
    })
}

/// The `combine` object (ADR-0897 §9): the fused stage's figures and one
/// entry per source, each carrying the scan object of its kind (a nested
/// combine carries none — its inner sources do).
fn combine_json(combine: &crate::wire::PlanCombineWire) -> Value {
    let sources: Vec<Value> = combine
        .sources
        .iter()
        .map(|source| {
            let mut entry = Map::new();
            entry.insert("source".to_string(), json!(source.source));
            let (kind, index, scan_entry) = match &source.scan {
                crate::wire::PlanCombineSourceScan::Vector { index, scan } => (
                    crate::wire::CombineSourceKind::Vector.as_str(),
                    Some(index.as_str()),
                    Some(("vector_scan", vector_scan_json(scan))),
                ),
                crate::wire::PlanCombineSourceScan::Fulltext { index, scan } => (
                    crate::wire::CombineSourceKind::Fulltext.as_str(),
                    Some(index.as_str()),
                    Some(("fulltext_scan", fulltext_scan_json(scan))),
                ),
                crate::wire::PlanCombineSourceScan::Combine => {
                    (crate::wire::CombineSourceKind::Combine.as_str(), None, None)
                }
            };
            entry.insert("kind".to_string(), json!(kind));
            entry.insert("index".to_string(), json!(index));
            entry.insert("candidates".to_string(), json!(source.candidates));
            if let Some((key, value)) = scan_entry {
                entry.insert(key.to_string(), value);
            }
            Value::Object(entry)
        })
        .collect();
    json!({
        "fused_entries": combine.fused_entries,
        "fused_bytes": combine.fused_bytes,
        "sources": sources,
    })
}

/// The walk's chosen start (always present, `null` when the operator
/// walked no pattern) and the rung that served its `MATCH` walk (LABS-1117,
/// always present, `null` when no rung served it) — the document's one
/// absence spelling for both.
fn actual_start_kernel(metrics: &PlanMetricsWire) -> ActualWalk {
    let start = match &metrics.start {
        Some(start) => json!({
            "element": start.element,
            "backward": start.backward,
            "reason": start.reason,
        }),
        None => Value::Null,
    };
    let kernel = match metrics.kernel {
        Some(rung) => json!({"rung": rung.as_str(), "hops": rung.hops()}),
        None => Value::Null,
    };
    ActualWalk { start, kernel }
}

/// The walk's two document entries, named for the same reason as
/// [`ActualFrontier`].
struct ActualWalk {
    start: Value,
    kernel: Value,
}

#[cfg(test)]
#[path = "agent_plan/tests.rs"]
mod tests;
