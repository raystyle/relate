//! Count-fold entry points for the composable morsel pipeline, with parallel
//! morsel work-stealing over read-only MVCC snapshots.
//!
//! The counting sinks (`LenTallySink`, `TerminalTallySink`,
//! `WeightedCountSink`) live here, with the count folds that construct
//! them; the sink contract and the rows/exists sinks live in
//! `morsel_pipeline_sink.rs`. Every tally accumulates through the one
//! overflow-checked add, `checked_add_tally`.

#[cfg(test)]
use std::cell::Cell;
use std::ops::ControlFlow;

use relate_core::tokens::{available_headroom, rounded_logical_bytes, WorkspaceCharge};
use relate_core::{Error, NodeId, RelId, Result};
use relate_ir::MatchMode;

use crate::ctx::ExecCtx;
use crate::eval::bytecode::BATCH_ROWS;
use crate::exec::agg_fold::FoldedReturn;
use crate::exec::chain_dp;
use crate::exec::degree_count::{BothEndDegreePlan, HeadHopDegreePlan, TerminalHopCount};
use crate::exec::kernels::count_entry::CountEntry;
use crate::exec::kernels::count_fold_tail;
use crate::exec::kernels::matcher::{Chain, Hop};
use crate::exec::match_folds::FoldCtx;
use crate::exec::morsel_node_filter::PreparedNodeFilter;
use crate::exec::morsel_pipeline::{MorselChunk, PipelineRunner};
use crate::exec::morsel_pipeline_sink::MorselSink;
use crate::exec::parallel;
use crate::exec::parallel_budget::{self, PipelineEnds};
use crate::exec::WalkTallies;
use crate::graph::AdjReadGuards;
use crate::pattern_walk::CandidateStream;

/// The plain length tally: every consumed chunk adds its row count —
/// the `count(*)` fold's sink, holding the one number it answers.
struct LenTallySink {
    tally: u128,
}

impl MorselSink for LenTallySink {
    fn consume(&mut self, _ctx: ExecCtx<'_>, chunk: &MorselChunk) -> Result<()> {
        // The one checked-add policy every tally in this file answers —
        // a plain `+=` would fork it and wrap where the siblings error.
        checked_add_tally(&mut self.tally, chunk.len() as u128)
    }
}

/// Sink tallying `O(1)` terminal-hop completions (optionally scaled by per-row
/// head-hop multiplicity weights when `chunk.weights` is populated).
struct TerminalTallySink<'a> {
    terminal: &'a TerminalHopCount,
    prefix_hops: &'a [Hop<'a>],
    overlap_offset: usize,
    tallies: WalkTallies,
    tally: u128,
}

impl<'a> TerminalTallySink<'a> {
    /// The one construction: the terminal proof and the window this
    /// drive drains — `len` hops of `chain` starting at `start_hop` (0
    /// for the whole-prefix drive, 1 for the both-end window). The hop
    /// slice and the overlap offset the terminal proof indexes by are
    /// both derived from that one window, so they cannot disagree.
    fn new(
        terminal: &'a TerminalHopCount,
        chain: &'a Chain<'a>,
        start_hop: usize,
        len: usize,
    ) -> Self {
        Self {
            terminal,
            prefix_hops: &chain.hops[start_hop..start_hop + len],
            overlap_offset: start_hop,
            tallies: WalkTallies::default(),
            tally: 0,
        }
    }
}

impl MorselSink for TerminalTallySink<'_> {
    fn consume(&mut self, ctx: ExecCtx<'_>, chunk: &MorselChunk) -> Result<()> {
        let guards = ctx.graph.base().adj_read_guards();
        for r in 0..chunk.len() {
            ctx.graph.cancel_tick()?;
            let completions = self.terminal.completions_with_guards(
                ctx,
                &guards,
                chunk,
                r,
                self.prefix_hops,
                self.overlap_offset,
                &self.tallies,
            );
            let weight = chunk.weights.get(r).copied().unwrap_or(1);
            checked_add_tally(
                &mut self.tally,
                u128::from(weight) * u128::from(completions),
            )?;
        }
        Ok(())
    }
}

fn checked_add_tally(acc: &mut u128, part: u128) -> Result<()> {
    *acc = acc
        .checked_add(part)
        .ok_or_else(|| Error::execution("count overflow"))?;
    Ok(())
}

/// Execute a `k >= 3` chain count fold with both-end degree folding (head-hop
/// weight on slot 1 + terminal-hop degree on slot `k - 1`), traversing only the
/// `k - 2` middle hops. Returns `Ok(None)` if a concurrent write invalidated
/// the consistency proof mid-pass.
fn morsel_both_end_count(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    plan: &BothEndDegreePlan,
    slot1_starts: &CandidateStream,
) -> Result<Option<u128>> {
    if slot1_starts.is_empty() {
        return Ok(plan.is_still_valid(ctx.graph).then_some(0));
    }
    let middle_len = chain.hops.len() - 2;
    let per_worker = PipelineRunner::total_stage_bytes(middle_len, true) as u64;
    let n_starts = parallel_budget::stream_estimated_len(slot1_starts, ctx.graph);
    let budget = parallel_budget::pipeline_budget(
        ctx.graph,
        n_starts,
        &chain.hops[1..1 + middle_len],
        PipelineEnds::BothEndsFolded,
    );
    let head_weight =
        |guards: &AdjReadGuards<'_>, node: relate_core::NodeId, tallies: &WalkTallies| {
            plan.head.degree_with_guards(guards, node, tallies)
        };
    if let Some(total) = parallel::run_stream_parallel(
        ctx,
        slot1_starts,
        budget,
        per_worker,
        0u128,
        |worker_ctx, source| {
            let mut runner = PipelineRunner::new_window(worker_ctx, chain, 1, middle_len, true)?;
            let mut start_filter = PreparedNodeFilter::prepare(worker_ctx, &chain.hops[0].target)?;
            let mut sink = TerminalTallySink::new(&plan.terminal, chain, 1, middle_len);
            source.for_each_batch(worker_ctx.graph, |batch| {
                worker_ctx.graph.cancel_tick()?;
                runner.execute_batch(batch, &mut start_filter, Some(&head_weight), &mut sink)?;
                Ok(ControlFlow::Continue(()))
            })?;
            Ok(sink.tally)
        },
        checked_add_tally,
    )? {
        return Ok(plan.is_still_valid(ctx.graph).then_some(total));
    }

    let mut runner = PipelineRunner::new_window(ctx, chain, 1, middle_len, true)?;
    let mut sink = TerminalTallySink::new(&plan.terminal, chain, 1, middle_len);
    runner.execute_stream(
        slot1_starts,
        &chain.hops[0].target,
        Some(&head_weight),
        &mut sink,
    )?;
    Ok(plan.is_still_valid(ctx.graph).then_some(sink.tally))
}

/// Sink tallying weighted surviving rows from a head-hop-folded pipeline,
/// subtracting 1 on any 2-hop same-directed self-loop (`b == c`) whose rel type
/// overlaps the folded head hop (`DifferentRelationships`).
struct WeightedCountSink<'a> {
    /// Non-empty sorted type IDs overlapping the folded head hop, when a 2-hop
    /// same-directed self-loop can reuse the head hop's edge.
    self_loop_overlap: Option<&'a [relate_names::RelTypeId]>,
    tally: u128,
}

impl<'a> WeightedCountSink<'a> {
    fn new(self_loop_overlap: Option<&'a [relate_names::RelTypeId]>) -> Self {
        debug_assert!(
            self_loop_overlap.is_none_or(|ov| !ov.is_empty()),
            "HeadHopDegreePlan guarantees self_loop_overlap is non-empty when Some"
        );
        Self {
            self_loop_overlap,
            tally: 0,
        }
    }
}

impl MorselSink for WeightedCountSink<'_> {
    fn consume(&mut self, ctx: ExecCtx<'_>, chunk: &MorselChunk) -> Result<()> {
        let mut batch_sum: u128 = 0;
        if let Some(overlap) = self.self_loop_overlap {
            let src = &chunk.nodes[0];
            let dst = &chunk.nodes[1];
            let rels = &chunk.rels[0];
            let ts = ctx.graph.snapshot_ts();
            for r in 0..chunk.len() {
                let mut w = chunk.weights[r];
                if src[r] == dst[r]
                    && ctx
                        .graph
                        .base()
                        .rel_identity_at(rels[r], ts)
                        .is_some_and(|(_, _, tid)| overlap.contains(&tid))
                {
                    w = w.saturating_sub(1);
                }
                batch_sum += u128::from(w);
            }
        } else {
            for &w in &chunk.weights[..chunk.len()] {
                batch_sum += u128::from(w);
            }
        }
        checked_add_tally(&mut self.tally, batch_sum)
    }
}

/// Execute a `k >= 2` chain count fold with head-hop degree weighting on slot 1,
/// traversing `hops[1..]` in batched, parallel `MorselPipeline`.
fn morsel_head_hop_count(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    plan: &HeadHopDegreePlan,
    slot1_starts: &CandidateStream,
) -> Result<Option<u128>> {
    if slot1_starts.is_empty() {
        return Ok(plan.is_still_valid(ctx.graph).then_some(0));
    }
    let tail_len = chain.hops.len() - 1;
    let per_worker = PipelineRunner::total_stage_bytes(tail_len, true) as u64;
    let n_starts = parallel_budget::stream_estimated_len(slot1_starts, ctx.graph);
    let budget = parallel_budget::pipeline_budget(
        ctx.graph,
        n_starts,
        &chain.hops[1..],
        PipelineEnds::Plain,
    );
    let head_weight =
        |guards: &AdjReadGuards<'_>, node: relate_core::NodeId, tallies: &WalkTallies| {
            plan.head.degree_with_guards(guards, node, tallies)
        };
    let overlap = plan.self_loop_overlap.as_deref();
    if let Some(total) = parallel::run_stream_parallel(
        ctx,
        slot1_starts,
        budget,
        per_worker,
        0u128,
        |worker_ctx, source| {
            let mut runner = PipelineRunner::new_window(worker_ctx, chain, 1, tail_len, true)?;
            let mut start_filter = PreparedNodeFilter::prepare(worker_ctx, &chain.hops[0].target)?;
            let mut sink = WeightedCountSink::new(overlap);
            source.for_each_batch(worker_ctx.graph, |batch| {
                worker_ctx.graph.cancel_tick()?;
                runner.execute_batch(batch, &mut start_filter, Some(&head_weight), &mut sink)?;
                Ok(ControlFlow::Continue(()))
            })?;
            Ok(sink.tally)
        },
        checked_add_tally,
    )? {
        return Ok(plan.is_still_valid(ctx.graph).then_some(total));
    }

    let mut runner = PipelineRunner::new_window(ctx, chain, 1, tail_len, true)?;
    let mut sink = WeightedCountSink::new(overlap);
    runner.execute_stream(
        slot1_starts,
        &chain.hops[0].target,
        Some(&head_weight),
        &mut sink,
    )?;
    Ok(plan.is_still_valid(ctx.graph).then_some(sink.tally))
}

/// The ADR-0739 short-circuit's drive construction — the prefix
/// runner beside its terminal tally sink, one spelling for the
/// parallel worker and the serial fallback (the worker alone prepares
/// the explicit start filter; the serial stream filters its own
/// starts through `execute_stream`).
fn terminal_folded_drive<'a>(
    ctx: ExecCtx<'a>,
    chain: &'a Chain<'a>,
    prefix_len: usize,
    terminal: &'a TerminalHopCount,
) -> Result<(PipelineRunner<'a>, TerminalTallySink<'a>)> {
    Ok((
        PipelineRunner::new_prefix(ctx, chain, prefix_len)?,
        TerminalTallySink::new(terminal, chain, 0, prefix_len),
    ))
}

/// Maximum estimated start count inspected for hub-row edge-span splitting
/// (REL8-3434): above this, seed-level morsel work-stealing already has enough
/// independent start rows to keep workers busy.
const MAX_HUB_SPLIT_STARTS: usize = 64;

/// Minimum visible first-hop edges on a single hub start to split into
/// contiguous batch-aligned worker spans (16 full `BATCH_ROWS` batches = 4
/// batches per worker on 4 threads).
const MIN_HUB_SPLIT_EDGES: usize = 16 * BATCH_ROWS;

/// Bounded per-window edge buffer ceiling (ADR-0555: peak workspace memory
/// stays O(1) independent of hub degree even on multi-million-edge supernodes).
const MAX_HUB_EDGE_WINDOW: usize = 64 * BATCH_ROWS;

#[cfg(test)]
thread_local! {
    static HUB_SPLIT_ENGAGED: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn take_hub_split_count() -> usize {
    HUB_SPLIT_ENGAGED.with(|c| c.replace(0))
}

/// Split large-degree hub start rows across read-only query workers using one
/// contiguous `BATCH_ROWS`-aligned first-hop edge span per worker (REL8-3434),
/// with batched static-label checks (`PipelineRunner::new_unmemoized`) and no
/// per-batch queue handoffs.
///
/// Shared by `morsel_count` (`LenTallySink`) and `morsel_agg_parallel`
/// (`AggregateSink`). Returns `Ok(true)` once `starts` has been consumed into
/// `coord_sink`; returns `Ok(false)` without touching `starts` when hub
/// splitting is ineligible (serial run, pending writes, too many starts, or
/// `expand_into` on hop 0).
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_morsel_hub_split<S, Out, RunWorker, Merge>(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    starts: &CandidateStream,
    n_starts: usize,
    per_worker: u64,
    coord_sink: &mut S,
    run_worker: RunWorker,
    mut merge: Merge,
) -> Result<bool>
where
    S: MorselSink,
    Out: Send,
    RunWorker:
        Fn(ExecCtx<'_>, &mut PipelineRunner<'_>, NodeId, &[(RelId, NodeId)]) -> Result<Out> + Sync,
    Merge: FnMut(&mut S, Out) -> Result<()>,
{
    if n_starts == 0
        || n_starts > MAX_HUB_SPLIT_STARTS
        || !parallel::can_run_parallel(ctx.graph)
        || chain.hops[0].expand_into.is_some()
    {
        return Ok(false);
    }

    let hop0_types = ctx.graph.rel_types_of(chain.hops[0].rel);
    let hop0_dir = chain.hops[0].traverse;
    // Fast pre-check for pre-resolved `Ids` streams (e.g. index-sought starts):
    // if no candidate meets `MIN_HUB_SPLIT_EDGES`, decline without touching
    // `starts` so downstream fast paths like `try_two_hop_intersect` engage.
    if let CandidateStream::Ids(ids) = starts {
        let guards = ctx.graph.base().adj_read_guards();
        if !ids
            .iter()
            .any(|&node| guards.typed_adj_len(node, hop0_dir, &hop0_types) >= MIN_HUB_SPLIT_EDGES)
        {
            return Ok(false);
        }
    }

    let mut runner = PipelineRunner::new(ctx, chain)?;
    let surviving = runner.collect_filtered_starts(starts, &chain.start)?;
    if surviving.is_empty() {
        return Ok(true);
    }

    let mut hubs: Vec<(NodeId, usize)> = Vec::new();
    let mut regular: Vec<NodeId> = Vec::new();
    {
        let guards = ctx.graph.base().adj_read_guards();
        for &node in &surviving {
            let deg = guards.typed_adj_len(node, hop0_dir, &hop0_types);
            if deg >= MIN_HUB_SPLIT_EDGES {
                hubs.push((node, deg));
            } else {
                regular.push(node);
            }
        }
    }

    // No hub start: run the already-filtered starts once (no double scan).
    if hubs.is_empty() {
        runner.execute_filtered_starts(&regular, coord_sink)?;
        return Ok(true);
    }

    if !regular.is_empty() {
        runner.execute_filtered_starts(&regular, coord_sink)?;
    }

    let ts = ctx.graph.snapshot_ts();
    let mut seen = crate::UsedSet::default();
    for (hub_node, deg) in hubs {
        ctx.graph.cancel_tick()?;
        let window_cap = deg.min(MAX_HUB_EDGE_WINDOW);
        let edge_bytes =
            (window_cap as u64).saturating_mul(std::mem::size_of::<(RelId, NodeId)>() as u64);
        // Reserve the bounded first-hop edge window only when workspace headroom
        // comfortably covers both the window and at least 2 parallel workers;
        // otherwise fall back to the bounded-scratch serial path cleanly.
        let can_fit = available_headroom().is_none_or(|headroom| {
            rounded_logical_bytes(edge_bytes)
                .saturating_add(rounded_logical_bytes(per_worker.saturating_mul(2)))
                <= headroom
        });
        let charge = if can_fit {
            WorkspaceCharge::retain(edge_bytes).ok()
        } else {
            None
        };
        let Some(_edge_charge) = charge else {
            runner.execute_filtered_starts(&[hub_node], coord_sink)?;
            continue;
        };

        let mut edges: Vec<(RelId, NodeId)> = Vec::with_capacity(window_cap);
        let mut dispatch_window = |buf: &mut Vec<(RelId, NodeId)>| -> Result<()> {
            if buf.is_empty() {
                return Ok(());
            }
            if buf.len() >= 2 * BATCH_ROWS
                && parallel::run_spans_parallel(
                    ctx,
                    buf,
                    BATCH_ROWS,
                    per_worker,
                    (),
                    |worker_ctx, span| {
                        let mut worker_runner = PipelineRunner::new_unmemoized(worker_ctx, chain)?;
                        run_worker(worker_ctx, &mut worker_runner, hub_node, span)
                    },
                    |_, out| merge(coord_sink, out),
                )?
                .is_some()
            {
                #[cfg(test)]
                HUB_SPLIT_ENGAGED.with(|c| c.set(c.get() + 1));
                buf.clear();
                return Ok(());
            }
            runner.execute_first_hop_edges(hub_node, buf, coord_sink)?;
            buf.clear();
            Ok(())
        };

        // Stream the hub's adjacency in O(1)-bounded windows of at most
        // `MAX_HUB_EDGE_WINDOW` edges so peak memory never scales with degree.
        let mut cursor = 0usize;
        if deg <= MAX_HUB_EDGE_WINDOW {
            {
                let guards = ctx.graph.base().adj_read_guards();
                let rels = ctx.graph.base().rels_read_guard();
                guards.for_each_hop_at(
                    &rels,
                    hub_node,
                    hop0_dir,
                    ts,
                    &hop0_types,
                    &mut seen,
                    |rid, peer| {
                        edges.push((rid, peer));
                    },
                );
            }
            dispatch_window(&mut edges)?;
        } else {
            // For hubs exceeding `MAX_HUB_EDGE_WINDOW`, flush each full window
            // before collecting the next (releasing adjacency guards around
            // parallel worker execution).
            loop {
                ctx.graph.cancel_tick()?;
                let mut skipped = 0usize;
                let mut hit_end = true;
                {
                    let guards = ctx.graph.base().adj_read_guards();
                    let rels = ctx.graph.base().rels_read_guard();
                    seen.clear();
                    guards.for_each_hop_at(
                        &rels,
                        hub_node,
                        hop0_dir,
                        ts,
                        &hop0_types,
                        &mut seen,
                        |rid, peer| {
                            if skipped < cursor {
                                skipped += 1;
                                return;
                            }
                            if edges.len() < window_cap {
                                edges.push((rid, peer));
                            } else {
                                hit_end = false;
                            }
                        },
                    );
                }
                cursor += edges.len();
                dispatch_window(&mut edges)?;
                if hit_end {
                    break;
                }
            }
        }
    }

    Ok(true)
}

/// Execute a chain count fold via the morsel pipeline without materializing rows.
pub(crate) fn morsel_count(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    starts: CandidateStream,
) -> Result<u128> {
    let n_starts = parallel_budget::stream_estimated_len(&starts, ctx.graph);
    // ADR-0739: short-circuit an unfiltered, label-homogeneous terminal hop in O(1).
    if let Some(terminal) = TerminalHopCount::prove(ctx, chain) {
        let prefix_len = chain.hops.len() - 1;
        let per_worker = PipelineRunner::total_stage_bytes(prefix_len, false) as u64;
        let budget = parallel_budget::pipeline_budget(
            ctx.graph,
            n_starts,
            &chain.hops[..prefix_len],
            PipelineEnds::TerminalFolded,
        );
        if let Some(total) = parallel::run_stream_parallel(
            ctx,
            &starts,
            budget,
            per_worker,
            0u128,
            |worker_ctx, source| {
                let (mut runner, mut sink) =
                    terminal_folded_drive(worker_ctx, chain, prefix_len, &terminal)?;
                let mut start_filter = PreparedNodeFilter::prepare(worker_ctx, &chain.start)?;
                source.for_each_batch(worker_ctx.graph, |batch| {
                    worker_ctx.graph.cancel_tick()?;
                    runner.execute_batch(batch, &mut start_filter, None, &mut sink)?;
                    Ok(ControlFlow::Continue(()))
                })?;
                Ok(sink.tally)
            },
            checked_add_tally,
        )? {
            if terminal.is_still_valid(ctx.graph) {
                return Ok(total);
            }
        } else {
            let (mut runner, mut sink) = terminal_folded_drive(ctx, chain, prefix_len, &terminal)?;
            runner.execute_stream(&starts, &chain.start, None, &mut sink)?;
            if terminal.is_still_valid(ctx.graph) {
                return Ok(sink.tally);
            }
        }
    }

    let per_worker = PipelineRunner::total_stage_bytes(chain.hops.len(), false) as u64;
    let mut hub_sink = LenTallySink { tally: 0 };
    if try_morsel_hub_split(
        ctx,
        chain,
        &starts,
        n_starts,
        per_worker,
        &mut hub_sink,
        |_worker_ctx, worker_runner, hub_node, span| {
            let mut sink = LenTallySink { tally: 0 };
            worker_runner.execute_first_hop_edges(hub_node, span, &mut sink)?;
            Ok(sink.tally)
        },
        |dst, part| checked_add_tally(&mut dst.tally, part),
    )? {
        return Ok(hub_sink.tally);
    }
    let budget =
        parallel_budget::pipeline_budget(ctx.graph, n_starts, &chain.hops, PipelineEnds::Plain);
    if let Some(total) = parallel::run_stream_parallel(
        ctx,
        &starts,
        budget,
        per_worker,
        0u128,
        |worker_ctx, source| {
            let mut runner = PipelineRunner::new(worker_ctx, chain)?;
            let mut start_filter = PreparedNodeFilter::prepare(worker_ctx, &chain.start)?;
            let mut sink = LenTallySink { tally: 0 };
            source.for_each_batch(worker_ctx.graph, |batch| {
                worker_ctx.graph.cancel_tick()?;
                runner.execute_batch(batch, &mut start_filter, None, &mut sink)?;
                Ok(ControlFlow::Continue(()))
            })?;
            Ok(sink.tally)
        },
        checked_add_tally,
    )? {
        return Ok(total);
    }

    let mut runner = PipelineRunner::new(ctx, chain)?;
    let mut sink = LenTallySink { tally: 0 };
    runner.execute_stream(&starts, &chain.start, None, &mut sink)?;
    Ok(sink.tally)
}

/// Flip an acyclic `k >= 2` chain (`(n0)-[h0]-(n1)-...-(nk)` -> `(nk)-[h_{k-1}.flip()]-...-(n0)`)
/// in place without cloning `NodeTarget`s, so a tail-unfiltered chain can
/// execute via `HeadHopDegreePlan` when the interior node adjacent to the tail
/// is at least as selective as `start`.
fn flip_acyclic_chain(chain: Chain<'_>) -> Chain<'_> {
    let k = chain.hops.len();
    debug_assert!(k >= 2);
    let mut nodes: Vec<super::kernels::program::NodeTarget<'_>> = Vec::with_capacity(k + 1);
    nodes.push(chain.start);
    let mut rels = Vec::with_capacity(k);
    for hop in chain.hops {
        rels.push((hop.rel, hop.traverse));
        nodes.push(hop.target);
    }
    nodes.reverse();
    rels.reverse();
    let mut node_iter = nodes.into_iter();
    let new_start = node_iter.next().expect("chain has start node");
    let mut prev_pattern = new_start.pattern;
    let mut new_hops = Vec::with_capacity(k);
    for ((rel, traverse), target) in rels.into_iter().zip(node_iter) {
        let next_pattern = target.pattern;
        new_hops.push(super::kernels::matcher::Hop {
            rel,
            traverse: traverse.flip(),
            target,
            seed: prev_pattern,
            seed_on_start: relate_planner::seed_on_rel_start(rel, true),
            expand_into: None,
        });
        prev_pattern = next_pattern;
    }
    Chain {
        start: new_start,
        hops: new_hops,
        cross_filters: chain.cross_filters,
    }
}

/// The fold entry: `clauses` starts at the `MATCH`, its `RETURN count(...)` follows.
pub(crate) fn try_fold_morsel_count(ctx: &FoldCtx<'_>) -> Result<Option<FoldedReturn>> {
    if let Some(folded) = crate::exec::degree_count::try_fold_star_degree_count(ctx)? {
        return Ok(Some(folded));
    }
    let Some(entry) = CountEntry::open_any_mode(ctx) else {
        return Ok(None);
    };
    let Some(mut contract) = entry.chain() else {
        return Ok(None);
    };
    let exec = entry.exec_ctx();
    // ADR-0739: O(V) 2-hop degree-product when both outer endpoints are
    // unfiltered and label-homogeneous (covers both same- and opposite-direction).
    if entry.match_mode == MatchMode::DifferentRelationships
        && contract.hops.len() == 2
        && contract.cross_filters.is_empty()
        && contract.hops.iter().all(|h| h.expand_into.is_none())
    {
        if let Some(count) = entry.try_two_hop_degree_count(&contract)? {
            return Ok(count_fold_tail(exec.graph, count, entry.item));
        }
    }
    if let Some(count) = chain_dp::try_chain_dp_count(exec, &entry, &contract, entry.match_mode)? {
        entry.mark_engaged();
        return Ok(count_fold_tail(exec.graph, count, entry.item));
    }
    if entry.match_mode != MatchMode::DifferentRelationships {
        return Ok(None);
    }
    if let Some(plan) = BothEndDegreePlan::prove(exec, &contract) {
        let slot1_starts = entry.scan_target_stream(&contract.hops[0].target)?;
        if let Some(count) = morsel_both_end_count(exec, &contract, &plan, &slot1_starts)? {
            entry.mark_engaged();
            return Ok(count_fold_tail(exec.graph, count, entry.item));
        }
    }
    if let Some(plan) = HeadHopDegreePlan::prove(exec, &contract) {
        let slot1_starts = entry.scan_target_stream(&contract.hops[0].target)?;
        if let Some(count) = morsel_head_hop_count(exec, &contract, &plan, &slot1_starts)? {
            entry.mark_engaged();
            return Ok(count_fold_tail(exec.graph, count, entry.item));
        }
    }
    // Symmetric tail-foldable case: when the planner oriented an acyclic chain
    // so the unfiltered hop sits at the tail (`TerminalHopCount`), flip to run
    // `HeadHopDegreePlan` from the adjacent interior node ONLY when its
    // candidate stream is at most as large as `start`'s (preserving selective
    // outer-endpoint index seeks).
    let k = contract.hops.len();
    if k >= 2
        && contract.cross_filters.is_empty()
        && contract.hops.iter().all(|h| h.expand_into.is_none())
        && TerminalHopCount::prove(exec, &contract).is_some()
    {
        let start_stream = entry.scan_target_stream(&contract.start)?;
        let interior_stream = entry.scan_target_stream(&contract.hops[k - 2].target)?;
        let est_start = parallel_budget::stream_estimated_len(&start_stream, exec.graph);
        let est_interior = parallel_budget::stream_estimated_len(&interior_stream, exec.graph);
        if est_interior <= est_start {
            *contract = flip_acyclic_chain(*contract);
            if let Some(plan) = HeadHopDegreePlan::prove(exec, &contract) {
                if let Some(count) =
                    morsel_head_hop_count(exec, &contract, &plan, &interior_stream)?
                {
                    entry.mark_engaged();
                    return Ok(count_fold_tail(exec.graph, count, entry.item));
                }
            }
            *contract = flip_acyclic_chain(*contract);
        }
    }
    let (exec, starts) = entry.scan_stream(&contract)?;
    let count = morsel_count(exec, &contract, starts)?;
    Ok(count_fold_tail(exec.graph, count, entry.item))
}
