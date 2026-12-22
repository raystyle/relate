//! The exact vector scan's two arms: the node arm on the canonical morsel pool
//! (ADR-0879, ADR-0791) and the serial streaming relationship arm. Split from
//! the scan orchestration in `exec::vector` so the per-candidate fold, its
//! scoring and the pool drive have one home — the `mod rerank` precedent.

use relate_core::{NodeId, Result, Value};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::BATCH_ROWS;
use crate::exec::candidates::{enumerated_node_prop, for_each_relationship_population, TopWindow};
use crate::exec::morsel_zero_hop_kit::ZeroHopScan;
use crate::exec::parallel::{run_chunks_parallel, run_stream_parallel, BatchSource, ChunkSource};
use crate::exec::parallel_budget::{stream_estimated_len, vector_scan_budget};
use crate::exec::search_filters::{search_filter_passes, PreparedSearchFilter};
use crate::overlay::ExecGraph;
use crate::pattern_walk::CandidateStream;
use crate::vector_config::StorableMetric;
use crate::vector_similarity::{value_coords, PreparedQuery};

use super::rerank::{admit_scored, charge_cancel_ticks, exact_fold};
use super::{node_filters_pass, VectorScan};

// The exact scan's parallel-engagement count (ADR-0879), take-and-reset by
// the facade's tests to pin that a large population takes the pool's morsels
// instead of the serial loop. Process-wide (a `SharedCounter`): the facade
// may answer a query on a thread the reading test does not run on. The key is
// the index population's labels, so one test's scans do not bleed into
// another's reading when the shared integration binary runs them
// concurrently.
#[cfg(any(test, feature = "test-hooks"))]
static PARALLEL_VALUE_SCANS: crate::graph::build_counter::SharedCounter =
    crate::graph::build_counter::SharedCounter::new();

/// Take the number of exact vector scans over the index population named by
/// `labels` (its labels joined by `,`) that ran on the morsel pool,
/// resetting it — the test seam behind the off-by-default `test-hooks`
/// feature.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub fn take_vector_parallel_scans(labels: &str) -> u64 {
    PARALLEL_VALUE_SCANS.take(labels)
}

#[cfg(any(test, feature = "test-hooks"))]
fn note_parallel_value_scan(labels: &[String]) {
    PARALLEL_VALUE_SCANS.bump(&labels.join(","));
}

#[cfg(not(any(test, feature = "test-hooks")))]
fn note_parallel_value_scan(_labels: &[String]) {}

// The filter-first engagement count: a filtered exact scan that took the
// pre-filtered pass (either arm — pool or serial fallback) bumps it, so
// the facade's tests pin engagement without a public wire counter. Same
// process-wide, label-keyed shape as `PARALLEL_VALUE_SCANS` above.
#[cfg(any(test, feature = "test-hooks"))]
static FILTER_FIRST_SCANS: crate::graph::build_counter::SharedCounter =
    crate::graph::build_counter::SharedCounter::new();

/// Take the number of filtered exact vector scans over the index
/// population named by `labels` (its labels joined by `,`) that engaged
/// the filter-first pre-filter, resetting it — the test seam behind the
/// off-by-default `test-hooks` feature.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub fn take_vector_filter_first_scans(labels: &str) -> u64 {
    FILTER_FIRST_SCANS.take(labels)
}

#[cfg(any(test, feature = "test-hooks"))]
fn note_filter_first_scan(labels: &[String]) {
    FILTER_FIRST_SCANS.bump(&labels.join(","));
}

#[cfg(not(any(test, feature = "test-hooks")))]
fn note_filter_first_scan(_labels: &[String]) {}

// The identity-narrowed scan count: an exact scan whose population was the
// identity allowlist's probed members rather than the enumerated label.
// Same process-wide, label-keyed test-seam shape as the counts above.
#[cfg(any(test, feature = "test-hooks"))]
static IDENTITY_NARROWED_SCANS: crate::graph::build_counter::SharedCounter =
    crate::graph::build_counter::SharedCounter::new();

/// Take the number of exact vector scans over the index population named
/// by `labels` that probed an identity allowlist instead of enumerating the
/// label, resetting it — the test seam behind the off-by-default
/// `test-hooks` feature.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub fn take_vector_identity_narrowed_scans(labels: &str) -> u64 {
    IDENTITY_NARROWED_SCANS.take(labels)
}

#[cfg(any(test, feature = "test-hooks"))]
pub(super) fn note_identity_narrowed_scan(labels: &[String]) {
    IDENTITY_NARROWED_SCANS.bump(&labels.join(","));
}

#[cfg(not(any(test, feature = "test-hooks")))]
pub(super) fn note_identity_narrowed_scan(_labels: &[String]) {}

// The filter-first POOL-arm count: only a `run_stream_parallel` engagement
// bumps it, so the facade's tests pin that a large enough filtered
// population took the morsels instead of the serial fallback — the
// `PARALLEL_VALUE_SCANS` twin for the stream-driven pass.
#[cfg(any(test, feature = "test-hooks"))]
static FILTER_FIRST_PARALLEL_SCANS: crate::graph::build_counter::SharedCounter =
    crate::graph::build_counter::SharedCounter::new();

/// Take the number of filter-first scans over the index population named by
/// `labels` that ran on the morsel pool, resetting it — the test seam
/// behind the off-by-default `test-hooks` feature.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub fn take_vector_filter_first_parallel_scans(labels: &str) -> u64 {
    FILTER_FIRST_PARALLEL_SCANS.take(labels)
}

#[cfg(any(test, feature = "test-hooks"))]
fn note_filter_first_parallel_scan(labels: &[String]) {
    FILTER_FIRST_PARALLEL_SCANS.bump(&labels.join(","));
}

#[cfg(not(any(test, feature = "test-hooks")))]
fn note_filter_first_parallel_scan(_labels: &[String]) {}

/// One carrier's score from its stored indexed value: the coordinate parse
/// and the metric kernel, the one spelling both scan arms share.
pub(super) fn score_candidate(
    metric: StorableMetric,
    prepared: &PreparedQuery<'_>,
    value: Option<&Value>,
) -> Option<f64> {
    value_coords(value?)?.score(metric, prepared)
}

/// One population slice through the exact-rerank fold (`rerank::exact_fold`):
/// the companion's chunked cancellation charge, the single-key carrier read
/// (ADR-0706 decision 3), the score, and the filter-gated window admission.
/// The one body every worker's morsel and the serial fallback run.
fn fold_ids(
    graph: &ExecGraph<'_>,
    ids: impl Iterator<Item = i64>,
    top: &mut TopWindow,
    scan: &VectorScan<'_>,
    filters: &[PreparedSearchFilter<'_>],
) -> Result<()> {
    let (property, metric, prepared) = (&scan.property, scan.metric, &scan.query);
    exact_fold(
        ids,
        top,
        |row| charge_cancel_ticks(graph, row),
        |id| {
            score_candidate(
                metric,
                prepared,
                enumerated_node_prop(graph, id, property).as_ref(),
            )
        },
        |id| node_filters_pass(graph, id, filters),
    )
}

/// The one window merge both pool drives share: every row of a worker's
/// sorted window pushed into the coordinator's window under the same total
/// order — the two drives (`run_chunks_parallel`, `run_stream_parallel`)
/// must merge identically, so the rule exists once.
fn merge_window_rows(acc: &mut TopWindow, rows: Vec<(i64, f64)>) -> Result<()> {
    for (id, score) in rows {
        acc.push(score, id);
    }
    Ok(())
}

/// The relationship population's exact scan: one streaming sweep over bounded
/// relationship id chunks (no per-type postings, no up-front population
/// collection), charging cancellation per chunk inside
/// [`for_each_relationship_population`]. Serial by design (ADR-0879) — a record
/// sweep, not an id slice — with the same window shape and exact admission rule
/// ([`admit_scored`]) as the node arm.
pub(super) fn relationship_window(
    graph: &ExecGraph<'_>,
    scan: &VectorScan<'_>,
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
) -> Result<TopWindow> {
    let mut top = TopWindow::vector_window(limit);
    for_each_relationship_population(graph, &scan.detail, |id, properties| {
        let score = score_candidate(scan.metric, &scan.query, properties.get(&scan.property));
        admit_scored(&mut top, id, score, || {
            search_filter_passes(graph, id, &properties, filters)
        })
    })?;
    Ok(top)
}

/// The node population's exact scan: the ids sliced into
/// [`ParallelBudget::decide`]'s morsels on the pool, or — when the pool
/// declines (threads <= 1, pending writes, a nested worker, tight headroom,
/// `wasm32`, or a work estimate below the threshold) — the identical
/// `fold_ids` body over the whole population. One body, one window shape; the
/// mode is the pool's decision, never a second implementation.
///
/// The merge is order-independent and the result is identical to the serial
/// scan: a candidate in the global top-k has fewer than `k` better candidates
/// in its own morsel share, so it survives that worker's window; the
/// coordinator's window then ranks the survivors under the same total order
/// (`f32`-exact scores, element id ascending on ties). Filters keep their
/// pre-ranking semantics — a row's other properties are read only when the
/// window that would keep it is evaluated in that worker, so a parallel run
/// may read the filter of a row the global window later drops; the retained
/// answer is unchanged.
pub(super) fn node_window(
    ctx: ExecCtx<'_>,
    ids: &[i64],
    scan: &VectorScan<'_>,
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
) -> Result<TopWindow> {
    let detail = &scan.detail;
    let (budget, per_worker_bytes) = vector_scan_budget(ids.len(), scan.query.dimension(), limit);
    let Some(merged) = run_chunks_parallel(
        ctx,
        ids,
        budget,
        per_worker_bytes,
        TopWindow::vector_window(limit),
        |worker_ctx, source: &ChunkSource<'_, i64>| {
            // The worker's own `limit`-sized window is its bounded state, so
            // it is charged like every parallel operator's per-worker scratch
            // (ADR-0463): inside the worker-ledger scope `spawn_workers`
            // installs, the charge folds into the statement's ledger and the
            // operator's PROFILE peak (ADR-0871).
            let _window_charge =
                relate_core::tokens::WorkspaceCharge::retain_with(|| per_worker_bytes)?;
            let mut top = TopWindow::vector_window(limit);
            source.for_each_chunk(worker_ctx.graph, |chunk| {
                fold_ids(
                    worker_ctx.graph,
                    chunk.iter().copied(),
                    &mut top,
                    scan,
                    filters,
                )
            })?;
            Ok(top.into_sorted_rows())
        },
        merge_window_rows,
    )?
    else {
        let mut top = TopWindow::vector_window(limit);
        fold_ids(ctx.graph, ids.iter().copied(), &mut top, scan, filters)?;
        return Ok(top);
    };
    note_parallel_value_scan(&detail.labels);
    Ok(merged)
}

/// The filter-first exact scan: the search filter's conjuncts pre-reduce
/// the candidate stream on the same pool pass that scores the survivors,
/// so a row's vector is read and scored only when its filter properties
/// pass. Each worker prepares a [`ZeroHopFilter`](super::super::morsel_zero_hop_kit::ZeroHopFilter)
/// from `prefilter`, selects the surviving ids of each morsel into one
/// bounded batch (≤ `BATCH_ROWS`), and feeds them through the shared
/// [`fold_ids`] into its own `limit`-sized `TopWindow`; the coordinator
/// merges the windows under the same total order as [`node_window`], so
/// the answer is the serial scan's answer. No global survivor vector is
/// built (ADR-0555); the survivor batch rides the per-worker charge.
///
/// The serial fallback is the identical body over `BatchSource::Serial` —
/// the pool's decline (threads ≤ 1, tight headroom, `wasm32`, a work
/// estimate below the threshold) changes the drive, never the answer.
/// The exact `PreparedSearchFilter` gate inside `fold_ids` stays the
/// admission authority: the pre-filter only narrows which ids are scored.
pub(super) fn filtered_node_window(
    ctx: ExecCtx<'_>,
    stream: &CandidateStream,
    prefilter: &ZeroHopScan<'_>,
    scan: &VectorScan<'_>,
    limit: usize,
    filters: &[PreparedSearchFilter<'_>],
) -> Result<TopWindow> {
    let (budget, per_worker_bytes) = vector_scan_budget(
        stream_estimated_len(stream, ctx.graph),
        scan.query.dimension(),
        limit,
    );
    // The survivor batch (≤ BATCH_ROWS ids) is per-worker scratch beside
    // the window: fold it into the charged per-worker bytes (ADR-0463).
    let per_worker_bytes = per_worker_bytes.saturating_add(
        u64::try_from(BATCH_ROWS * std::mem::size_of::<NodeId>())
            .expect("survivor batch bytes fit in u64"),
    );
    let fold_batch = |graph: &ExecGraph<'_>, batch: &[NodeId], top: &mut TopWindow| -> Result<()> {
        fold_ids(graph, batch.iter().copied(), top, scan, filters)
    };
    let Some(merged) = run_stream_parallel(
        ctx,
        stream,
        budget,
        per_worker_bytes,
        TopWindow::vector_window(limit),
        |worker_ctx, source| {
            let _window_charge =
                relate_core::tokens::WorkspaceCharge::retain_with(|| per_worker_bytes)?;
            let mut top = TopWindow::vector_window(limit);
            prefilter.for_each_surviving_batch(
                worker_ctx,
                BatchSource::Parallel(source),
                |batch| fold_batch(worker_ctx.graph, batch, &mut top),
            )?;
            Ok(top.into_sorted_rows())
        },
        merge_window_rows,
    )?
    else {
        let mut top = TopWindow::vector_window(limit);
        prefilter.for_each_surviving_batch(ctx, BatchSource::Serial(stream), |batch| {
            fold_batch(ctx.graph, batch, &mut top)
        })?;
        note_filter_first_scan(&scan.detail.labels);
        return Ok(top);
    };
    note_filter_first_scan(&scan.detail.labels);
    note_filter_first_parallel_scan(&scan.detail.labels);
    Ok(merged)
}
