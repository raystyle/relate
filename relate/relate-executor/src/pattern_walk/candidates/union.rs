//! Disjunction union serves for the candidate funnel (LABS-1083): per-arm
//! crossover classification, plain-`LIMIT` early-decline gating, deferred
//! label scans for partially-indexed unions, and tiered-set deduplication.

use std::collections::BTreeMap;

use relate_core::{NodeId, Result, Value};
use relate_ir::DisjunctionArms;
use relate_names::SmallName;

use crate::overlay::ExecGraph;
use crate::tiered_set::{id_word, TieredWordSet, WordHash};

use super::Seek;

/// Per-arm source for a disjunction union serve: either an index-served id list
/// or a label list deferred to a label scan on a crossover-declined arm.
pub(super) enum ArmSource {
    Served(Vec<NodeId>),
    Scan(Vec<String>),
}

/// Phase-1 crossover classification for one disjunction arm.
enum ArmClass {
    Serve(Vec<String>),
    Declined(Vec<String>),
}

/// Result of attempting a per-arm disjunction union for one seek:
/// - `Full`: every arm was index-served (no label scan needed).
/// - `Partial`: at least one arm was index-served while at least one sibling
///   arm exceeded ADR-0493's crossover gate; its label scans stay deferred so
///   `Prepared::first_answered` can prefer a later fully-served seek first.
pub(super) enum UnionAttempt {
    Full(Vec<NodeId>),
    Partial(Vec<ArmSource>),
}

/// Render one disjunction arm's borrowed label names into the graph lookup's
/// `String` key space (one render per arm).
pub(super) fn arm_labels<'a>(arm: impl Iterator<Item = &'a SmallName>) -> Vec<String> {
    arm.map(|label| label.to_string()).collect()
}

/// Look up one non-empty disjunction arm (or conjunction base) through
/// [`ExecGraph::lookup_nodes_upto`]: non-empty label lists always serve.
pub(super) fn lookup_arm(
    graph: &ExecGraph<'_>,
    labels: &[String],
    props: &BTreeMap<String, Value>,
    cap: Option<usize>,
) -> Vec<NodeId> {
    graph
        .lookup_nodes_upto(labels, props, cap)
        .expect("a disjunction arm's labels are non-empty: lookup_nodes always serves")
}

/// The disjunction fold's union serve (LABS-1083): every arm's label set
/// is a static conjunction, so the seek answers as the union of the
/// per-arm keyed postings — consult each disjunct arm's index in turn,
/// accumulate into one id set deduplicated by `NodeId` through
/// [`union_dedup`] (a node carrying two disjunct labels yields ONE
/// candidate; the `Or` predicate yields each node once).
///
/// An arm with no serving index declines the whole union, as does a union
/// where every arm exceeds ADR-0493's crossover threshold. Under a plain
/// `SKIP+LIMIT` cap (`plain_want`, no `ORDER BY` / `DISTINCT`),
/// [`relate_planner::plain_limit_declines_mixed_union`] decides before any arm
/// is materialized whether halting early beats building and sorting the union.
pub(super) fn seek_union(
    graph: &ExecGraph<'_>,
    seek: &Seek,
    arms: &DisjunctionArms<'_>,
    plain_want: Option<usize>,
) -> Result<Option<UnionAttempt>> {
    // Phase 1: classify each arm's crossover once (O(log N) posting-length
    // probe, zero materialization).
    let (arm_classes, declined_rows) = arms.arms().fold(
        (Vec::with_capacity(arms.disjuncts().len()), 0u64),
        |(mut classes, declined_rows), arm| {
            let labels = arm_labels(arm);
            match seek.crossover_declined_rows(graph, &labels) {
                Some(rows) => {
                    classes.push(ArmClass::Declined(labels));
                    (classes, declined_rows.saturating_add(rows))
                }
                None => {
                    classes.push(ArmClass::Serve(labels));
                    (classes, declined_rows)
                }
            }
        },
    );

    if let Some(want) = plain_want {
        if relate_planner::plain_limit_declines_mixed_union(
            want as u64,
            declined_rows,
            graph.base().approx_node_count(),
        ) {
            return Ok(None);
        }
    }

    // Phase 2: serve non-declined arms via index without re-running the
    // crossover probe; defer label scans for declined arms until the union
    // is actually selected.
    let mut plan: Vec<ArmSource> = Vec::with_capacity(arm_classes.len());
    for class in arm_classes {
        match class {
            ArmClass::Declined(labels) => plan.push(ArmSource::Scan(labels)),
            ArmClass::Serve(labels) => {
                let Some(ids) = seek.serve(graph, &labels, None) else {
                    return Ok(None);
                };
                plan.push(ArmSource::Served(ids.into_ids()));
            }
        }
    }
    if !plan
        .iter()
        .any(|source| matches!(source, ArmSource::Served(_)))
    {
        return Ok(None);
    }
    if plan
        .iter()
        .any(|source| matches!(source, ArmSource::Scan(_)))
    {
        return Ok(Some(UnionAttempt::Partial(plan)));
    }
    materialize_union(graph, plan).map(|ids| Some(UnionAttempt::Full(ids)))
}

/// Materialize a prepared disjunction union plan, running deferred per-arm
/// label scans only when the plan is actually chosen.
pub(super) fn materialize_union(
    graph: &ExecGraph<'_>,
    plan: Vec<ArmSource>,
) -> Result<Vec<NodeId>> {
    let empty_props = BTreeMap::new();
    let per_arm = plan.into_iter().map(|source| match source {
        ArmSource::Served(ids) => ids,
        ArmSource::Scan(labels) => lookup_arm(graph, &labels, &empty_props, None),
    });
    union_dedup(per_arm)
}

/// The union of the per-arm served answers, deduplicated by node id and
/// ascending — the one per-arm union spelling every disjunction serve
/// reads (the keyed seek union and the scan tail's per-arm property
/// lookup alike). The dedup set is the tiered word set (ADR-0522): its
/// inline tier holds the common keyed case's handful of ids
/// allocation-free; ids enter it as [`id_word`]s.
pub(super) fn union_dedup(served: impl Iterator<Item = Vec<NodeId>>) -> Result<Vec<NodeId>> {
    let mut seen = TieredWordSet::new(WordHash::Id);
    let mut ids = Vec::new();
    for arm_ids in served {
        for id in arm_ids {
            if seen.insert(id_word(id), "union")? {
                ids.push(id);
            }
        }
    }
    ids.sort_unstable();
    Ok(ids)
}
