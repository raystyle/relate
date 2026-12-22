//! Parallel and unified degree-count execution for grouped and ungrouped
//! `morsel_agg` (ADR-0791).
//!
//! Each scoped worker owns a local [`AggregateSink`] (charging the shared
//! coordinator [`relate_core::tokens::TokenLedger`] via `WorkerLedgerGuard`)
//! and returns an owned [`PartialSink`]. The coordinator merges each
//! `PartialSink` sequentially via [`AggAccum::merge_from`] and drops it
//! immediately so its [`WorkspaceCharge`] releases before the next merge.

use std::ops::ControlFlow;

use relate_core::tokens::{WorkspaceCharge, CHARGE_QUANTUM_BYTES};
use relate_core::{NodeId, Result};
use relate_names::PropKeyId;

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{SelectionMask, BATCH_ROWS};
use crate::overlay::SeatShape;
use crate::pattern_walk::CandidateStream;

use super::degree_count::{
    DegreeAggTarget, MorselAggDegreePlan, ProvenHop, TerminalAggSink, TwoHopDegreePlan,
};
use super::kernels::matcher::Chain;
use super::kernels::program::NodeTarget;
use super::kernels::scan_stream;
use super::morsel_agg::{sync_group_charge, AggregateSink, SinkStorage};
use super::morsel_agg_types::{AggAccum, AggSpec};
use super::morsel_node_filter::PreparedNodeFilter;
use super::morsel_pipeline::PipelineRunner;
use super::parallel;
use super::parallel_budget::{self, PipelineEnds};
use super::pushdown::Residual;
use super::WalkTallies;

/// Owned worker-local aggregate state returned across `std::thread::scope` and
/// merged sequentially on the coordinator thread.
pub(super) struct PartialSink {
    storage: SinkStorage,
    _group_charge: WorkspaceCharge,
    bindings: u64,
}

pub(super) fn into_partial(sink: AggregateSink<'_>) -> PartialSink {
    PartialSink {
        storage: sink.storage,
        _group_charge: sink.group_charge,
        bindings: sink.bindings,
    }
}

#[must_use]
pub(super) enum MergeOutcome {
    Merged,
    VariantsDiffer,
}

pub(super) fn try_merge_partial_sink(
    dst_sink: &mut AggregateSink<'_>,
    partial: PartialSink,
) -> Result<MergeOutcome> {
    let PartialSink {
        storage: src_storage,
        _group_charge,
        bindings,
    } = partial;
    let graph = dst_sink.graph;
    let agg_count = dst_sink.agg_specs.len();
    let retained = &mut dst_sink.group_retained;
    let charge = &mut dst_sink.group_charge;
    match (&mut dst_sink.storage, src_storage) {
        (SinkStorage::Ungrouped { accs: dst }, SinkStorage::Ungrouped { accs: src }) => {
            for (a, b) in dst.iter_mut().zip(src) {
                a.merge_from(b, retained, graph)?;
            }
        }
        (
            SinkStorage::SingleNode {
                groups: dst,
                node_order: dst_order,
                ..
            },
            SinkStorage::SingleNode {
                groups: mut src,
                node_order: src_order,
                ..
            },
        ) => {
            for node in src_order {
                let src_accs = src
                    .remove(&node)
                    .expect("node_order only records keys inserted into groups");
                if let Some(dst_accs) = dst.get_mut(&node) {
                    for (a, b) in dst_accs.iter_mut().zip(src_accs) {
                        a.merge_from(b, retained, graph)?;
                    }
                } else {
                    retained.add_single_node_landing(
                        graph,
                        SeatShape::of::<AggAccum>(agg_count),
                        0,
                    )?;
                    for acc in &src_accs {
                        acc.charge_moved_payload(retained, graph)?;
                    }
                    dst_order.push(node);
                    dst.insert(node, src_accs);
                }
            }
        }
        (SinkStorage::General { groups: dst, .. }, SinkStorage::General { groups: src, .. }) => {
            for (group_keys, (key_vals, src_accs)) in src {
                if let Some((_, dst_accs)) = dst.get_mut(&group_keys) {
                    for (a, b) in dst_accs.iter_mut().zip(src_accs) {
                        a.merge_from(b, retained, graph)?;
                    }
                } else {
                    retained.add_group_landing(
                        graph,
                        dst.len(),
                        &group_keys,
                        key_vals.len(),
                        SeatShape::of::<AggAccum>(agg_count),
                    )?;
                    for acc in &src_accs {
                        acc.charge_moved_payload(retained, graph)?;
                    }
                    dst.insert(group_keys, (key_vals, src_accs));
                }
            }
        }
        _ => return Ok(MergeOutcome::VariantsDiffer),
    }
    dst_sink.bindings = dst_sink.bindings.saturating_add(bindings);
    drop(_group_charge);
    sync_group_charge(retained, charge)?;
    Ok(MergeOutcome::Merged)
}

fn merge_partial_sink(dst_sink: &mut AggregateSink<'_>, partial: PartialSink) -> Result<()> {
    match try_merge_partial_sink(dst_sink, partial)? {
        MergeOutcome::Merged => Ok(()),
        MergeOutcome::VariantsDiffer => {
            unreachable!("merge_partial_sink called on mismatched SinkStorage variants")
        }
    }
}

/// Outcome of filtering one morsel of 1-hop anchors through
/// [`for_each_admitted_anchor_degree`].
#[must_use]
pub(super) enum AnchorBatchOutcome {
    /// Every admitted anchor satisfied any required non-null proof and was
    /// visited.
    Admitted,
    /// At least one admitted anchor carried a null on the required unique
    /// property; the caller must decline the shortcut cleanly.
    Vetoed,
}

/// Filter one bounded morsel of 1-hop anchors through `filter`, optionally
/// verify that every admitted anchor carries `require_non_null` as non-null,
/// and invoke `on_degree(anchor, deg)` for each survivor with `deg > 0` under
/// a single per-morsel `AdjReadGuards` acquisition. Returns
/// [`AnchorBatchOutcome::Vetoed`] when `require_non_null` fails on this batch.
pub(super) fn for_each_admitted_anchor_degree(
    ctx: ExecCtx<'_>,
    batch: &[NodeId],
    filter: &mut PreparedNodeFilter<'_>,
    proven: &ProvenHop,
    tallies: &WalkTallies,
    require_non_null: Option<&relate_names::NamedToken<PropKeyId>>,
    mut on_degree: impl FnMut(NodeId, u64),
) -> Result<AnchorBatchOutcome> {
    ctx.graph.cancel_tick()?;
    let mut mask = SelectionMask::all_set(batch.len());
    filter.filter_batch(ctx, batch, &mut mask)?;
    if mask.count_ones(batch.len()) == 0 {
        return Ok(AnchorBatchOutcome::Admitted);
    }
    if let Some(prop) = require_non_null {
        if !ctx.graph.all_masked_prop_non_null(batch, &mask, prop) {
            return Ok(AnchorBatchOutcome::Vetoed);
        }
    }
    let guards = ctx.graph.base().adj_read_guards();
    for idx in mask.iter_set(batch.len()) {
        let anchor = batch[idx];
        let deg = proven.degree_with_guards(&guards, anchor, tallies);
        if deg > 0 {
            on_degree(anchor, deg);
        }
    }
    Ok(AnchorBatchOutcome::Admitted)
}

/// Filter one bounded morsel of 1-hop anchors and record their `O(1)` degrees
/// under a single per-morsel `AdjReadGuards` acquisition.
fn eval_one_hop_degree_batch(
    ctx: ExecCtx<'_>,
    batch: &[NodeId],
    filter: &mut PreparedNodeFilter<'_>,
    proven: &ProvenHop,
    tallies: &WalkTallies,
    deg_buf: &mut [(NodeId, u64); BATCH_ROWS],
    sink: &mut AggregateSink<'_>,
) -> Result<ControlFlow<()>> {
    let mut count = 0usize;
    let outcome = for_each_admitted_anchor_degree(
        ctx,
        batch,
        filter,
        proven,
        tallies,
        None,
        |anchor, deg| {
            deg_buf[count] = (anchor, deg);
            count += 1;
        },
    )?;
    debug_assert!(matches!(outcome, AnchorBatchOutcome::Admitted));
    for &(anchor, deg) in &deg_buf[..count] {
        sink.record_node_count(anchor, u128::from(deg))?;
    }
    Ok(ControlFlow::Continue(()))
}

/// Filter one bounded morsel of 2-hop middle nodes and record their degree
/// products under a single per-morsel `AdjReadGuards` acquisition, deferring
/// rare self-loop-overlap nodes until after `guards` drops.
#[allow(clippy::too_many_arguments)]
fn eval_two_hop_degree_batch(
    ctx: ExecCtx<'_>,
    batch: &[NodeId],
    filter: &mut PreparedNodeFilter<'_>,
    plan: &TwoHopDegreePlan,
    tallies: &WalkTallies,
    paths_buf: &mut [(NodeId, u128); BATCH_ROWS],
    slow_buf: &mut Vec<(NodeId, u64, u64)>,
    sink: &mut AggregateSink<'_>,
) -> Result<ControlFlow<()>> {
    ctx.graph.cancel_tick()?;
    let mut mask = SelectionMask::all_set(batch.len());
    filter.filter_batch(ctx, batch, &mut mask)?;
    if mask.count_ones(batch.len()) == 0 {
        return Ok(ControlFlow::Continue(()));
    }
    let mut count = 0usize;
    slow_buf.clear();
    {
        let guards = ctx.graph.base().adj_read_guards();
        for idx in mask.iter_set(batch.len()) {
            let mid = batch[idx];
            match plan.eval_middle_node_with_guards(&guards, mid, tallies) {
                Ok(0) => {}
                Ok(paths) => {
                    paths_buf[count] = (mid, paths);
                    count += 1;
                }
                Err((d1, d2)) => slow_buf.push((mid, d1, d2)),
            }
        }
    }
    for &(mid, paths) in &paths_buf[..count] {
        sink.record_node_count(mid, paths)?;
    }
    for &(mid, d1, d2) in slow_buf.iter() {
        let paths = plan.finish_self_loop_overlap(ctx.graph, mid, d1, d2, tallies)?;
        if paths > 0 {
            sink.record_node_count(mid, paths)?;
        }
    }
    Ok(ControlFlow::Continue(()))
}

fn open_anchor_stream(
    ctx: ExecCtx<'_>,
    bound_nodes: &[Option<NodeId>],
    slot: usize,
    target: &NodeTarget<'_>,
    residual: &Residual<'_>,
) -> Result<CandidateStream> {
    if let Some(id) = bound_nodes[slot] {
        Ok(CandidateStream::Ids(vec![id]))
    } else {
        scan_stream(ctx, target, residual)
    }
}

/// Start source for the unified `morsel_agg` execution ladder: either a
/// pre-resolved batch of slot-0 start `NodeId`s (carrying its own workspace
/// reservation) or a single entering row with its residual pushdown and
/// per-slot node bindings.
pub(super) enum StartSource<'a> {
    Batched {
        stream: CandidateStream,
        _charge: WorkspaceCharge,
    },
    SingleRow {
        residual: Residual<'a>,
        bound_nodes: &'a [Option<NodeId>],
    },
}

impl StartSource<'static> {
    pub(super) fn batched(starts: Vec<NodeId>, charge: WorkspaceCharge) -> Self {
        Self::Batched {
            stream: CandidateStream::Ids(starts),
            _charge: charge,
        }
    }
}

/// Unified `morsel_agg` execution ladder shared by single-row and batched
/// driving-table clauses: prove [`MorselAggDegreePlan`] → run degree plan
/// (resetting via `into_specs_and_drop` on concurrent-write invalidation) →
/// run general parallel/serial `PipelineRunner` over the same stream.
pub(super) fn run_starts_ladder<'a>(
    exec_ctx: ExecCtx<'a>,
    chain: &'a Chain<'a>,
    source: StartSource<'_>,
    mut sink: AggregateSink<'a>,
) -> Result<AggregateSink<'a>> {
    if let StartSource::Batched { stream, .. } = &source {
        if stream.is_empty() {
            return Ok(sink);
        }
    }
    let nslots = chain.hops.len() + 1;
    let can_parallel = sink.agg_specs.iter().all(AggSpec::is_parallel_mergeable)
        && parallel::can_run_parallel(exec_ctx.graph);

    let unbound;
    let (bound_nodes, bound_slots): (&[Option<NodeId>], Vec<bool>) = match &source {
        StartSource::Batched { .. } => {
            unbound = vec![None; nslots];
            let mut slots = vec![false; nslots];
            slots[0] = true;
            (&unbound, slots)
        }
        StartSource::SingleRow { bound_nodes, .. } => (
            *bound_nodes,
            bound_nodes.iter().map(Option::is_some).collect(),
        ),
    };

    let degree_plan = sink
        .agg_specs
        .iter()
        .all(AggSpec::is_pure_count)
        .then(|| MorselAggDegreePlan::prove(exec_ctx, chain, &sink, &bound_slots))
        .flatten();

    if let Some(plan) = degree_plan {
        let owned_stream;
        let stream = match &source {
            StartSource::Batched { stream, .. } => stream,
            StartSource::SingleRow {
                residual,
                bound_nodes,
            } => {
                let (slot, target) = plan.anchor(chain);
                owned_stream = open_anchor_stream(exec_ctx, bound_nodes, slot, target, residual)?;
                &owned_stream
            }
        };
        let valid = run_morsel_agg_degree_plan_on_stream(
            exec_ctx,
            chain,
            stream,
            bound_nodes,
            plan,
            can_parallel,
            &mut sink,
        )?;
        if valid {
            return Ok(sink);
        }
        let (key_specs, agg_specs) = sink.into_specs_and_drop();
        sink = AggregateSink::new(
            exec_ctx.graph,
            chain,
            exec_ctx.params,
            key_specs,
            agg_specs,
            nslots,
        )?;
    }

    let owned_stream;
    let stream = match &source {
        StartSource::Batched { stream, .. } => stream,
        StartSource::SingleRow {
            residual,
            bound_nodes,
        } => {
            owned_stream = open_anchor_stream(exec_ctx, bound_nodes, 0, &chain.start, residual)?;
            &owned_stream
        }
    };
    run_morsel_agg_general_on_stream(
        exec_ctx,
        chain,
        stream,
        bound_nodes,
        can_parallel,
        &mut sink,
    )?;
    Ok(sink)
}

/// Execute a proved [`MorselAggDegreePlan`] over `stream`, dispatching to
/// parallel workers when `can_parallel` is true and running the exact same
/// per-batch helper on the coordinator stream when serial or when
/// `run_stream_parallel` declines. Returns `Ok(true)` if the consistency proof
/// stayed valid, or `Ok(false)` if a concurrent write invalidated it.
#[expect(clippy::large_stack_arrays, reason = "fixed buffer by design")]
fn run_morsel_agg_degree_plan_on_stream(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    stream: &CandidateStream,
    bound_nodes: &[Option<NodeId>],
    plan: MorselAggDegreePlan<'_>,
    can_parallel: bool,
    sink: &mut AggregateSink<'_>,
) -> Result<bool> {
    let hops = chain.hops.len();
    let nslots = hops + 1;
    let key_specs = sink.key_specs.clone();
    let agg_specs = sink.agg_specs.clone();
    let scratch_bytes = sink.scratch_bytes;
    let can_parallel_anchor = can_parallel && bound_nodes[plan.anchor(chain).0].is_none();

    match plan {
        MorselAggDegreePlan::OneHop {
            anchor_target,
            proven,
            ..
        } => {
            let per_worker = scratch_bytes.max(CHARGE_QUANTUM_BYTES);
            let n_anchors = parallel_budget::stream_estimated_len(stream, ctx.graph);
            let budget = parallel_budget::star_budget(n_anchors, 1);
            let ran = if can_parallel_anchor {
                parallel::run_stream_parallel(
                    ctx,
                    stream,
                    budget,
                    per_worker,
                    (),
                    |worker_ctx, source| {
                        let mut filter = PreparedNodeFilter::prepare(worker_ctx, anchor_target)?;
                        let mut worker_sink = AggregateSink::new(
                            worker_ctx.graph,
                            chain,
                            worker_ctx.params,
                            key_specs.clone(),
                            agg_specs.clone(),
                            nslots,
                        )?;
                        let tallies = WalkTallies::default();
                        let mut deg_buf = [(0 as NodeId, 0u64); BATCH_ROWS];
                        source.for_each_batch(worker_ctx.graph, |batch| {
                            eval_one_hop_degree_batch(
                                worker_ctx,
                                batch,
                                &mut filter,
                                &proven,
                                &tallies,
                                &mut deg_buf,
                                &mut worker_sink,
                            )
                        })?;
                        drop(tallies);
                        Ok(into_partial(worker_sink))
                    },
                    |_, partial| merge_partial_sink(sink, partial),
                )?
            } else {
                None
            };
            if ran.is_none() {
                let mut filter = PreparedNodeFilter::prepare(ctx, anchor_target)?;
                let tallies = WalkTallies::default();
                let mut deg_buf = [(0 as NodeId, 0u64); BATCH_ROWS];
                stream.for_each_batch(ctx.graph, BATCH_ROWS, |batch| {
                    eval_one_hop_degree_batch(
                        ctx,
                        batch,
                        &mut filter,
                        &proven,
                        &tallies,
                        &mut deg_buf,
                        sink,
                    )
                })?;
            }
            Ok(proven.is_still_valid(ctx.graph))
        }
        MorselAggDegreePlan::TwoHop {
            middle_target,
            plan,
        } => {
            let per_worker = scratch_bytes.max(CHARGE_QUANTUM_BYTES);
            let n_middles = parallel_budget::stream_estimated_len(stream, ctx.graph);
            let budget = parallel_budget::star_budget(n_middles, 2);
            let ran = if can_parallel_anchor {
                parallel::run_stream_parallel(
                    ctx,
                    stream,
                    budget,
                    per_worker,
                    (),
                    |worker_ctx, source| {
                        let mut filter = PreparedNodeFilter::prepare(worker_ctx, middle_target)?;
                        let mut worker_sink = AggregateSink::new(
                            worker_ctx.graph,
                            chain,
                            worker_ctx.params,
                            key_specs.clone(),
                            agg_specs.clone(),
                            nslots,
                        )?;
                        let tallies = WalkTallies::default();
                        let mut paths_buf = [(0 as NodeId, 0u128); BATCH_ROWS];
                        let mut slow_buf = Vec::new();
                        source.for_each_batch(worker_ctx.graph, |batch| {
                            eval_two_hop_degree_batch(
                                worker_ctx,
                                batch,
                                &mut filter,
                                &plan,
                                &tallies,
                                &mut paths_buf,
                                &mut slow_buf,
                                &mut worker_sink,
                            )
                        })?;
                        drop(tallies);
                        Ok(into_partial(worker_sink))
                    },
                    |_, partial| merge_partial_sink(sink, partial),
                )?
            } else {
                None
            };
            if ran.is_none() {
                let mut filter = PreparedNodeFilter::prepare(ctx, middle_target)?;
                let tallies = WalkTallies::default();
                let mut paths_buf = [(0 as NodeId, 0u128); BATCH_ROWS];
                let mut slow_buf = Vec::new();
                stream.for_each_batch(ctx.graph, BATCH_ROWS, |batch| {
                    eval_two_hop_degree_batch(
                        ctx,
                        batch,
                        &mut filter,
                        &plan,
                        &tallies,
                        &mut paths_buf,
                        &mut slow_buf,
                        sink,
                    )
                })?;
            }
            Ok(plan.is_still_valid(ctx.graph))
        }
        MorselAggDegreePlan::Terminal {
            prefix_len,
            terminal,
        } => {
            if stream.is_empty() {
                return Ok(true);
            }
            let per_worker = (PipelineRunner::total_stage_bytes(prefix_len, false) as u64)
                .saturating_add(scratch_bytes);
            let n_starts = parallel_budget::stream_estimated_len(stream, ctx.graph);
            let budget = parallel_budget::pipeline_budget(
                ctx.graph,
                n_starts,
                &chain.hops[..prefix_len],
                PipelineEnds::TerminalFolded,
            );
            let ran = if can_parallel_anchor {
                parallel::run_stream_parallel(
                    ctx,
                    stream,
                    budget,
                    per_worker,
                    (),
                    |worker_ctx, source| {
                        let mut runner = PipelineRunner::new_prefix(worker_ctx, chain, prefix_len)?;
                        let mut start_filter =
                            PreparedNodeFilter::prepare(worker_ctx, &chain.start)?;
                        let mut worker_sink = AggregateSink::new(
                            worker_ctx.graph,
                            chain,
                            worker_ctx.params,
                            key_specs.clone(),
                            agg_specs.clone(),
                            nslots,
                        )?;
                        let mut agg_sink = TerminalAggSink::new(
                            &mut worker_sink,
                            &terminal,
                            &chain.hops[..prefix_len],
                            &bound_nodes[..hops],
                        );
                        source.for_each_batch(worker_ctx.graph, |batch| {
                            worker_ctx.graph.cancel_tick()?;
                            runner.execute_batch(batch, &mut start_filter, None, &mut agg_sink)?;
                            Ok(ControlFlow::Continue(()))
                        })?;
                        drop(agg_sink);
                        drop(runner);
                        Ok(into_partial(worker_sink))
                    },
                    |_, partial| merge_partial_sink(sink, partial),
                )?
            } else {
                None
            };
            if ran.is_none() {
                let mut runner = PipelineRunner::new_prefix(ctx, chain, prefix_len)?;
                let mut agg_sink = TerminalAggSink::new(
                    sink,
                    &terminal,
                    &chain.hops[..prefix_len],
                    &bound_nodes[..hops],
                );
                runner.execute_stream(stream, &chain.start, None, &mut agg_sink)?;
            }
            Ok(terminal.is_still_valid(ctx.graph))
        }
    }
}

/// Attempt parallel execution of the general `PipelineRunner` + `AggregateSink`
/// path over `stream`. `can_parallel` is computed once by the caller.
fn run_morsel_agg_general_on_stream(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    stream: &CandidateStream,
    bound_nodes: &[Option<NodeId>],
    can_parallel: bool,
    sink: &mut AggregateSink<'_>,
) -> Result<()> {
    if stream.is_empty() {
        return Ok(());
    }
    let hops = chain.hops.len();
    let nslots = hops + 1;
    let key_specs = sink.key_specs.clone();
    let agg_specs = sink.agg_specs.clone();
    let ran = if can_parallel && bound_nodes[0].is_none() {
        let n_starts = parallel_budget::stream_estimated_len(stream, ctx.graph);
        let per_worker = (PipelineRunner::total_stage_bytes(hops, false) as u64)
            .saturating_add(sink.scratch_bytes);
        if key_specs.is_empty() && agg_specs.iter().all(AggSpec::is_pure_count) {
            sink.set_bound_nodes(bound_nodes.to_vec());
            if super::morsel_pipeline_count::try_morsel_hub_split(
                ctx,
                chain,
                stream,
                n_starts,
                per_worker,
                sink,
                |worker_ctx, worker_runner, hub_node, span| {
                    let mut worker_sink = AggregateSink::new(
                        worker_ctx.graph,
                        chain,
                        worker_ctx.params,
                        key_specs.clone(),
                        agg_specs.clone(),
                        nslots,
                    )?;
                    worker_sink.set_bound_nodes(bound_nodes.to_vec());
                    worker_runner.execute_first_hop_edges(hub_node, span, &mut worker_sink)?;
                    Ok(into_partial(worker_sink))
                },
                merge_partial_sink,
            )? {
                return Ok(());
            }
        }
        let budget =
            parallel_budget::pipeline_budget(ctx.graph, n_starts, &chain.hops, PipelineEnds::Plain);
        parallel::run_stream_parallel(
            ctx,
            stream,
            budget,
            per_worker,
            (),
            |worker_ctx, source| {
                let mut runner = PipelineRunner::new(worker_ctx, chain)?;
                let mut start_filter = PreparedNodeFilter::prepare(worker_ctx, &chain.start)?;
                let mut worker_sink = AggregateSink::new(
                    worker_ctx.graph,
                    chain,
                    worker_ctx.params,
                    key_specs.clone(),
                    agg_specs.clone(),
                    nslots,
                )?;
                worker_sink.set_bound_nodes(bound_nodes.to_vec());
                source.for_each_batch(worker_ctx.graph, |batch| {
                    worker_ctx.graph.cancel_tick()?;
                    runner.execute_batch(batch, &mut start_filter, None, &mut worker_sink)?;
                    Ok(ControlFlow::Continue(()))
                })?;
                drop(runner);
                Ok(into_partial(worker_sink))
            },
            |_, partial| merge_partial_sink(sink, partial),
        )?
    } else {
        None
    };
    if ran.is_none() {
        let mut runner = PipelineRunner::new(ctx, chain)?;
        sink.set_bound_nodes(bound_nodes.to_vec());
        runner.execute_stream(stream, &chain.start, None, sink)?;
    }
    Ok(())
}
