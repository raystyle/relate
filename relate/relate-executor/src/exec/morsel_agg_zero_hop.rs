//! 0-hop aggregate fast paths dispatched from [`super::morsel_agg`]:
//! 1. Range-indexed count (`try_fold_zero_hop_range_count`): answers ungrouped
//!    pure-count projections (`count(*)` / `count(var)`) over a single range
//!    comparison on a static label conjunction or disjunction by streaming
//!    declared range postings through [`ExecGraph::count_range_arms`].
//! 2. Parallel filtered node-scan count (`try_fold_zero_hop_parallel_count`):
//!    answers ungrouped pure-count projections (`count(*)` / `count(var)`) over
//!    a 0-hop `MATCH (n:Label) WHERE <pred>` by partitioning [`CandidateStream`]
//!    morsels across read-only MVCC workers via [`super::parallel::run_stream_parallel`].
//! 3. Parallel grouped / multi-aggregate (`try_fold_zero_hop_parallel_grouped`):
//!    answers 0-hop grouped and non-count ungrouped aggregates over read-only
//!    MVCC snapshots with `NodeBytecode` batching and coordinator merge.
//! 4. Serial / overlay batch-chain grouped fold (`try_fold_zero_hop_batch_grouped`):
//!    answers 0-hop grouped and ungrouped aggregates on WASM, serial runs
//!    (`RELATE_QUERY_THREADS=1`), small graphs, and uncommitted write overlays
//!    by streaming ADR-0468 scan/filter survivor batches into `PartialTable`.

use std::collections::BTreeMap;

use relate_core::tokens::CHARGE_QUANTUM_BYTES;
use relate_core::{Error, Result, Value};
use relate_ir::{Expr, LabelScanShape, PathPattern};

use crate::ctx::ExecCtx;
use crate::overlay::ExecGraph;
use crate::pattern_walk::{binding, leaf_seek, Binding};
use crate::row::Row;

use super::agg_fold::{FoldOutput, FoldedReturn};
use super::morsel_zero_hop_kit::{
    finish_zero_hop_count, ParallelZeroHop, ZeroHopMatch, ZeroHopScan,
};
use super::parallel::{self, BatchSource};
use super::shortcut_common::{is_node_count, is_pattern_count, node_has_no_inline_predicates};

type ZeroHopLane = fn(
    &ExecGraph<'_>,
    &[Row],
    &PathPattern,
    &[Expr],
    &FoldOutput<'_>,
    &BTreeMap<String, Value>,
) -> Result<Option<FoldedReturn>>;

/// Try to fold a 0-hop aggregate `MATCH` through the four ordered lanes:
/// range-indexed count, parallel ungrouped pure-count, parallel grouped /
/// multi-aggregate, and the serial / write-overlay batch-chain lane.
pub(super) fn try_fold_zero_hop(
    graph: &ExecGraph<'_>,
    rows: &[Row],
    path: &PathPattern,
    conjuncts: &[Expr],
    output: &FoldOutput<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Option<FoldedReturn>> {
    const LANES: &[ZeroHopLane] = &[
        try_fold_zero_hop_range_count,
        try_fold_zero_hop_parallel_count,
        super::morsel_agg_zero_hop_grouped::try_fold_zero_hop_parallel_grouped,
        super::morsel_agg_zero_hop_grouped::try_fold_zero_hop_batch_grouped,
    ];
    for lane in LANES {
        if let Some(folded) = lane(graph, rows, path, conjuncts, output, params)? {
            return Ok(Some(folded));
        }
    }
    Ok(None)
}

/// Try to fold a 0-hop ungrouped pure-count `MATCH` (`count(*)` / `count(var)`)
/// over a single range comparison on a static label conjunction or disjunction.
///
/// Declines (`Ok(None)`) when:
/// - kernels are stood down for the graph,
/// - `rows` is not a single driving row,
/// - `path` needs GPM, is not a single relationship-free node, or carries
///   `force_scan` / inline node predicates,
/// - the node variable is already row-bound or its label expression is
///   not a static conjunction/disjunction (a mixed base's superset scan
///   is never counted wholesale),
/// - any projection item is not `count(*)` / `count(var)`,
/// - `conjuncts` is not a single range comparison seek,
/// - every arm exceeds ADR-0493's crossover threshold (`!Seek::servable`), or
/// - `ExecGraph::count_range_arms` declines (active write overlay or missing
///   range index).
fn try_fold_zero_hop_range_count(
    graph: &ExecGraph<'_>,
    rows: &[Row],
    path: &PathPattern,
    conjuncts: &[Expr],
    output: &FoldOutput<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Option<FoldedReturn>> {
    if super::kernels::kernels_stood_down(graph.base()) {
        return Ok(None);
    }
    let [entering] = rows else {
        return Ok(None);
    };
    if path.needs_gpm() {
        return Ok(None);
    }
    let ([np], true) = (&path.nodes[..], path.rels.is_empty()) else {
        return Ok(None);
    };
    if np.force_scan || !node_has_no_inline_predicates(np) {
        return Ok(None);
    }
    let Binding::Unbound(var) = binding(np, entering) else {
        return Ok(None);
    };
    let arms: Vec<Vec<String>> = match np.label_scan() {
        LabelScanShape::Disjunction(arms) => arms
            .arms()
            .map(|arm| arm.map(|label| label.to_string()).collect())
            .collect(),
        // The fold counts postings, never a superset: the exact
        // conjunction shapes only — a mixed base's scan over-answers,
        // so the shape declines to the path that filters per candidate.
        LabelScanShape::Exact => {
            vec![np.label_names().map(|label| label.to_string()).collect()]
        }
        LabelScanShape::Superset | LabelScanShape::All => return Ok(None),
    };
    if !output
        .items
        .iter()
        .all(|item| is_node_count(&item.expr, var))
    {
        return Ok(None);
    }
    let [conjunct] = conjuncts else {
        return Ok(None);
    };
    let Some(seek) = leaf_seek(var, conjunct, graph, entering, params) else {
        return Ok(None);
    };
    let Some(matched) = seek.count_range_arms(graph, &arms)? else {
        return Ok(None);
    };
    Ok(Some(finish_zero_hop_count(graph, output, matched as u64)?))
}

/// Fold every batch from `source` through `scan` into a surviving-node tally.
fn fold_batches_count(
    ctx: ExecCtx<'_>,
    scan: &ZeroHopScan<'_>,
    source: BatchSource<'_>,
) -> Result<u64> {
    let mut filter = scan.prepare(ctx)?;
    let mut tally = 0u64;
    source.for_each_batch(ctx.graph, |batch| {
        let mut count = 0u64;
        filter.for_each_survivor(ctx, batch, |_| count += 1)?;
        tally = tally
            .checked_add(count)
            .ok_or_else(|| Error::execution("count overflow"))?;
        Ok(())
    })?;
    Ok(tally)
}

/// Parallelize 0-hop filtered node-scan `count(*)` / `count(var)` over a
/// read-only MVCC snapshot via [`parallel::run_stream_parallel`].
///
/// Handles arbitrary read-only `WHERE` predicates — including `EXISTS { ... }`,
/// `NOT EXISTS { ... }`, `COUNT { ... }`, and inline node predicates — with
/// zero intermediate row materialization and strict per-worker `TokenLedger`
/// accounting (`with_worker_ledger`).
fn try_fold_zero_hop_parallel_count(
    graph: &ExecGraph<'_>,
    rows: &[Row],
    path: &PathPattern,
    conjuncts: &[Expr],
    output: &FoldOutput<'_>,
    params: &BTreeMap<String, Value>,
) -> Result<Option<FoldedReturn>> {
    let Some(matched) = ZeroHopMatch::admit(rows, path) else {
        return Ok(None);
    };
    if !output
        .items
        .iter()
        .all(|item| is_pattern_count(&item.expr, matched.shape.var_opt))
    {
        return Ok(None);
    }
    let exec_ctx = ExecCtx::new(graph, params);
    let Some(ParallelZeroHop {
        stream,
        scan,
        budget,
    }) = matched.prepare_parallel(exec_ctx, conjuncts, output)?
    else {
        return Ok(None);
    };
    if stream.is_empty() {
        return Ok(Some(finish_zero_hop_count(graph, output, 0)?));
    }

    let total = if let Some(parallel_total) = parallel::run_stream_parallel(
        exec_ctx,
        &stream,
        budget,
        CHARGE_QUANTUM_BYTES,
        0u64,
        |worker_ctx, source| fold_batches_count(worker_ctx, &scan, BatchSource::Parallel(source)),
        |acc, part| {
            *acc = acc
                .checked_add(part)
                .ok_or_else(|| Error::execution("count overflow"))?;
            Ok(())
        },
    )? {
        parallel_total
    } else {
        fold_batches_count(exec_ctx, &scan, BatchSource::Serial(&stream))?
    };

    Ok(Some(finish_zero_hop_count(graph, output, total)?))
}
