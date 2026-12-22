//! General `O(|E|)` parallel acyclic-chain count DP (ADR-0798).
//!
//! Computes exact path counts for acyclic fixed-length chains (`hops.len() >= 3`,
//! no `expand_into`, no cross-slot filters) where edge uniqueness holds
//! automatically — either under `MatchMode::RepeatableElements` or when every
//! pair of hops is provably disjoint (by relationship-type filter or by live
//! endpoint-label populations on the committed graph).
//!
//! Instead of enumerating `O(|paths|)` individual paths through `MorselPipeline`,
//! this factorized count mode propagates per-node path multiplicities hop by hop:
//!
//! `W_{j+1}[v] = sum_{(u -> v) in E_j} W_j[u]`
//!
//! running in `O(sum_j |E_j|)` total edge visits. When `head` (`hops[0]`) and/or
//! `terminal` (`hops[k - 1]`) are label-homogeneous and clean ([`ProvenHop`]),
//! those outer hops fold into `O(1)` degree weights so DP runs only over the
//! interior hops.
//!
//! # Invariants
//! - **Memory accounting (ADR-0463, ADR-0555)**: Charges both dense weight
//!   arrays and worst-case frontier `Vec<NodeId>` storage
//!   (`2 * span * (size_of::<u64>() + size_of::<NodeId>())`) upfront via
//!   [`WorkspaceCharge::try_retain_with`]. If the pool declines or `span >
//!   MAX_DP_SPAN`, returns `Ok(None)` cleanly so the caller falls back to
//!   streaming `morsel_both_end_count` / `morsel_count`.
//! - **O(|reached|) weight reset**: Between hops, `curr_weights` is zeroed only
//!   for active `curr_nodes` — never an `O(span)` memset.
//! - **Overflow fallback**: Per-node weights use `AtomicU64`. On `u64` overflow,
//!   returns `Ok(None)` cleanly to fall back to `u128` streaming counting.
//! - **Zero `unsafe`**: Parallel hop expansion uses `std::sync::atomic::AtomicU64`
//!   and `parallel::run_chunks_parallel` over read-only MVCC snapshots.

use std::mem::size_of;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Error, NodeId, Result};
use relate_ir::{Direction, MatchMode};

use crate::ctx::ExecCtx;
use crate::eval::bytecode::{SelectionMask, BATCH_ROWS};
use crate::exec::degree_count::ProvenHop;
use crate::exec::kernels::count_entry::CountEntry;
use crate::exec::kernels::matcher::{Chain, Hop};
use crate::exec::kernels::program::NodeTarget;
use crate::exec::morsel_node_filter::PreparedNodeFilter;
use crate::exec::parallel;
use crate::exec::parallel_budget::{self, ParallelBudget};
use crate::exec::WalkTallies;
use crate::graph::EndpointLabelFilter;
use crate::overlay::ExecGraph;
use crate::pattern_walk::CandidateStream;
use crate::store::RelTypes;

/// Maximum dense node-id span (~16M nodes -> 256 MiB for two `u64` arrays).
/// Larger spans decline cleanly to streaming `morsel_both_end_count` / `morsel_count`.
const MAX_DP_SPAN: usize = 1 << 24;

/// Estimated per-worker scratch bytes for parallel DP chunk loops.
const PER_WORKER_DP_BYTES: u64 = (BATCH_ROWS * size_of::<NodeId>()) as u64;

/// Canonical edge-uniqueness proof for fixed-length chains under
/// `DIFFERENT RELATIONSHIPS`: returns `true` iff every pair of hop relationship
/// type filters in `hop_types` is completely disjoint.
pub(crate) fn hops_pairwise_disjoint(hop_types: &[RelTypes]) -> bool {
    for i in 0..hop_types.len() {
        for j in (i + 1)..hop_types.len() {
            if !hop_types[i].is_disjoint(&hop_types[j]) {
                return false;
            }
        }
    }
    true
}

/// Return the possible `(src_node_idx, dst_node_idx)` directed orientations of
/// a relationship bound by `hop_idx` (`left = hop_idx`, `right = hop_idx + 1`).
#[inline]
fn hop_orientations(hop_idx: usize, dir: Direction) -> ([(usize, usize); 2], usize) {
    let left = hop_idx;
    let right = hop_idx + 1;
    match dir {
        Direction::Outgoing => ([(left, right), (0, 0)], 1),
        Direction::Incoming => ([(right, left), (0, 0)], 1),
        Direction::Both => ([(left, right), (right, left)], 2),
    }
}

/// Sound edge-uniqueness proof for `chain` under `DIFFERENT RELATIONSHIPS`:
/// returns `true` iff every pair of hops `(i, j)` (`i < j`) cannot bind the
/// same relationship `r: (u -> v)` on the live graph — either because their
/// relationship-type filters are disjoint, or because every orientation pair
/// `((src_i, dst_i), (src_j, dst_j))` has provably disjoint source or target
/// node populations on the exact committed `label_set_counts` snapshot.
fn hops_pairwise_disjoint_in_graph(
    ctx: ExecCtx<'_>,
    chain: &Chain<'_>,
    hop_types: &[RelTypes],
) -> bool {
    let mut overlap_pairs: Vec<(usize, usize, usize, usize)> = Vec::new();
    for i in 0..hop_types.len() {
        for j in (i + 1)..hop_types.len() {
            if !hop_types[i].is_disjoint(&hop_types[j]) {
                let (oi, ni) = hop_orientations(i, chain.hops[i].traverse);
                let (oj, nj) = hop_orientations(j, chain.hops[j].traverse);
                for &(si, di) in &oi[..ni] {
                    for &(sj, dj) in &oj[..nj] {
                        overlap_pairs.push((si, di, sj, dj));
                    }
                }
            }
        }
    }
    // Fast path: all pairs are already relationship-type disjoint (no graph
    // metadata lock needed, and uncommitted WriteScratch overlays stay eligible).
    if overlap_pairs.is_empty() {
        return true;
    }
    if !ctx.graph.sees_exact_base_stats() {
        return false;
    }

    let base = ctx.graph.base();
    let resolve = |pattern| {
        EndpointLabelFilter::resolve(base, pattern)
            .unwrap_or_else(EndpointLabelFilter::unconstrained)
    };
    let mut filters = Vec::with_capacity(chain.hops.len() + 1);
    filters.push(resolve(chain.start.pattern));
    for hop in &chain.hops {
        filters.push(resolve(hop.target.pattern));
    }

    ctx.graph
        .exact_endpoint_pairs_disjoint(&filters, &overlap_pairs)
}

#[inline]
fn slot_in(id: NodeId, span: usize) -> Result<usize> {
    match usize::try_from(id) {
        Ok(idx) if idx < span => Ok(idx),
        _ => Err(Error::internal(
            "chain-dp: node id past the view's id bound",
        )),
    }
}

fn alloc_atomic_weights(span: usize) -> Vec<AtomicU64> {
    let mut weights = Vec::with_capacity(span);
    weights.resize_with(span, || AtomicU64::new(0));
    weights
}

/// Proven acyclic-chain DP plan with optional `O(1)` head and terminal degree
/// folding.
struct ChainDpPlan {
    hop_types: Vec<RelTypes>,
    span: usize,
    head: Option<ProvenHop>,
    terminal: Option<ProvenHop>,
}

impl ChainDpPlan {
    /// Prove soundness of factorized hop-by-hop count DP for `chain` under
    /// `match_mode`. Returns `None` when any soundness or span gate declines.
    fn prove(ctx: ExecCtx<'_>, chain: &Chain<'_>, match_mode: MatchMode) -> Option<Self> {
        #[cfg(test)]
        if test_hooks::is_disabled() {
            return None;
        }
        let k = chain.hops.len();
        if k < 3 {
            return None;
        }
        if !chain.hops.iter().all(|h| h.expand_into.is_none()) || !chain.cross_filters.is_empty() {
            return None;
        }
        let hop_types: Vec<RelTypes> = chain
            .hops
            .iter()
            .map(|h| ctx.graph.rel_types_of(h.rel))
            .collect();
        if match_mode != MatchMode::RepeatableElements
            && !hops_pairwise_disjoint_in_graph(ctx, chain, &hop_types)
        {
            return None;
        }
        let span = usize::try_from(ctx.graph.node_id_bound()).ok()?;
        if span > MAX_DP_SPAN {
            return None;
        }

        // Independently prove O(1) degree folding for head (hop 0) and terminal
        // (hop k - 1). Because all hops are pairwise disjoint or repeatable,
        // no edge-uniqueness overlap adjustment is ever needed.
        let mut head = ProvenHop::prove(
            ctx,
            chain.hops[0].rel,
            chain.hops[0].traverse.flip(),
            &chain.start,
        );
        let mut terminal = ProvenHop::prove(
            ctx,
            chain.hops[k - 1].rel,
            chain.hops[k - 1].traverse,
            &chain.hops[k - 1].target,
        );
        if let (Some(h), Some(t)) = (&head, &terminal) {
            if h.write_epoch != t.write_epoch {
                head = None;
                terminal = None;
            }
        }

        Some(Self {
            hop_types,
            span,
            head,
            terminal,
        })
    }

    #[inline]
    fn is_still_valid(&self, graph: &ExecGraph<'_>) -> bool {
        self.head.as_ref().is_none_or(|h| h.is_still_valid(graph))
            && self
                .terminal
                .as_ref()
                .is_none_or(|t| t.is_still_valid(graph))
    }
}

/// Seed the initial DP frontier (`curr_nodes`, `curr_weights`) from
/// `start_stream`, filtering via `PreparedNodeFilter` and attaching either
/// `head.degree` (when `head` is proven) or unit weight `1`.
fn seed_frontier(
    ctx: ExecCtx<'_>,
    start_stream: &CandidateStream,
    start_target: &NodeTarget<'_>,
    head: Option<&ProvenHop>,
    curr_weights: &[AtomicU64],
) -> Result<Vec<NodeId>> {
    let span = curr_weights.len();
    let n_starts = parallel_budget::stream_estimated_len(start_stream, ctx.graph);
    let budget = ParallelBudget {
        est_work_units: u64::try_from(n_starts).unwrap_or(u64::MAX),
        min_chunk: 64,
        max_chunk: BATCH_ROWS,
    };

    if let Some(nodes) = parallel::run_stream_parallel(
        ctx,
        start_stream,
        budget,
        PER_WORKER_DP_BYTES,
        Vec::new(),
        |worker_ctx, source| {
            let mut filter = PreparedNodeFilter::prepare(worker_ctx, start_target)?;
            let tallies = WalkTallies::default();
            let mut local_nodes = Vec::new();
            source.for_each_batch(worker_ctx.graph, |batch| {
                worker_ctx.graph.cancel_tick()?;
                seed_batch(
                    worker_ctx,
                    batch,
                    &mut filter,
                    head,
                    &tallies,
                    curr_weights,
                    span,
                    &mut local_nodes,
                )?;
                Ok(ControlFlow::Continue(()))
            })?;
            Ok(local_nodes)
        },
        |all, mut part| {
            all.append(&mut part);
            Ok(())
        },
    )? {
        return Ok(nodes);
    }

    let mut filter = PreparedNodeFilter::prepare(ctx, start_target)?;
    let tallies = WalkTallies::default();
    let mut curr_nodes = Vec::new();
    start_stream.for_each_batch(ctx.graph, BATCH_ROWS, |batch| {
        ctx.graph.cancel_tick()?;
        seed_batch(
            ctx,
            batch,
            &mut filter,
            head,
            &tallies,
            curr_weights,
            span,
            &mut curr_nodes,
        )?;
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(curr_nodes)
}

#[allow(clippy::too_many_arguments)]
fn seed_batch(
    ctx: ExecCtx<'_>,
    batch: &[NodeId],
    filter: &mut PreparedNodeFilter<'_>,
    head: Option<&ProvenHop>,
    tallies: &WalkTallies,
    curr_weights: &[AtomicU64],
    span: usize,
    out_nodes: &mut Vec<NodeId>,
) -> Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut mask = SelectionMask::all_set(batch.len());
    filter.filter_batch(ctx, batch, &mut mask)?;
    if mask.count_ones(batch.len()) == 0 {
        return Ok(());
    }
    if let Some(head_hop) = head {
        let guards = ctx.graph.base().adj_read_guards();
        for idx in mask.iter_set(batch.len()) {
            let u = batch[idx];
            let deg = head_hop.degree_with_guards(&guards, u, tallies);
            if deg > 0 {
                let slot = slot_in(u, span)?;
                curr_weights[slot].store(deg, Ordering::Relaxed);
                out_nodes.push(u);
            }
        }
    } else {
        for idx in mask.iter_set(batch.len()) {
            let u = batch[idx];
            let slot = slot_in(u, span)?;
            curr_weights[slot].store(1, Ordering::Relaxed);
            out_nodes.push(u);
        }
    }
    Ok(())
}

/// Propagate weights across one hop `hop_idx` from `curr_nodes`/`curr_weights`
/// into `next_weights`, zeroing `curr_weights` for all visited `curr_nodes` in
/// `O(|curr_nodes|)`. Returns `Ok(None)` if any `u64` weight overflows.
#[allow(clippy::too_many_arguments)]
fn expand_hop(
    ctx: ExecCtx<'_>,
    hop_idx: usize,
    hop: &Hop<'_>,
    hop_types: &RelTypes,
    curr_nodes: &[NodeId],
    curr_weights: &[AtomicU64],
    next_weights: &[AtomicU64],
) -> Result<Option<Vec<NodeId>>> {
    let span = curr_weights.len();
    let hop_dir = hop.traverse;
    let budget = parallel_budget::chain_dp_hop_budget(ctx.graph, curr_nodes.len(), hop, hop_types);
    let overflow = AtomicBool::new(false);
    let out_of_bound = AtomicBool::new(false);

    if let Some(next_nodes) = parallel::run_chunks_parallel(
        ctx,
        curr_nodes,
        budget,
        PER_WORKER_DP_BYTES,
        Vec::new(),
        |worker_ctx, source| {
            let ts = worker_ctx.graph.snapshot_ts();
            let tallies = WalkTallies::default();
            let mut seen_scratch = crate::UsedSet::default();
            let mut local_next = Vec::new();
            source.for_each_chunk(worker_ctx.graph, |chunk| {
                worker_ctx.graph.cancel_tick()?;
                if overflow.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let adj = worker_ctx.graph.base().adj_read_guards();
                let rels = worker_ctx.graph.base().rels_read_guard();
                for &u in chunk {
                    worker_ctx.graph.cancel_tick()?;
                    let u_idx = slot_in(u, span)?;
                    let w = curr_weights[u_idx].load(Ordering::Relaxed);
                    curr_weights[u_idx].store(0, Ordering::Relaxed);
                    if w == 0 {
                        continue;
                    }
                    adj.for_each_hop_at(
                        &rels,
                        u,
                        hop_dir,
                        ts,
                        hop_types,
                        &mut seen_scratch,
                        |_rid, v| {
                            tallies.walk();
                            tallies.expansion_hop(hop_idx);
                            match usize::try_from(v) {
                                Ok(v_idx) if v_idx < span => {
                                    let prev = next_weights[v_idx].fetch_add(w, Ordering::Relaxed);
                                    if prev == 0 {
                                        local_next.push(v);
                                    }
                                    if prev.checked_add(w).is_none() {
                                        overflow.store(true, Ordering::Relaxed);
                                    }
                                }
                                _ => {
                                    out_of_bound.store(true, Ordering::Relaxed);
                                }
                            }
                        },
                    );
                }
                Ok(())
            })?;
            if out_of_bound.load(Ordering::Relaxed) {
                return Err(Error::internal(
                    "chain-dp: node id past the view's id bound",
                ));
            }
            Ok(local_next)
        },
        |all, mut part| {
            all.append(&mut part);
            Ok(())
        },
    )? {
        if overflow.load(Ordering::Relaxed) {
            return Ok(None);
        }
        return Ok(Some(next_nodes));
    }

    // Serial overlay-aware path (handles pending WriteScratch, small frontiers,
    // threads=1, tight memory pools, and wasm32).
    let tallies = WalkTallies::default();
    let mut next_nodes = Vec::new();
    for &u in curr_nodes {
        ctx.graph.cancel_tick()?;
        let u_idx = slot_in(u, span)?;
        let w = curr_weights[u_idx].load(Ordering::Relaxed);
        curr_weights[u_idx].store(0, Ordering::Relaxed);
        if w == 0 {
            continue;
        }
        let mut hit_overflow = false;
        ctx.graph
            .try_for_each_hop_resolved::<Error>(u, hop_dir, hop_types, |_rid, v| {
                ctx.graph.cancel_tick()?;
                tallies.walk();
                tallies.expansion_hop(hop_idx);
                let v_idx = slot_in(v, span)?;
                let prev = next_weights[v_idx].load(Ordering::Relaxed);
                match prev.checked_add(w) {
                    Some(sum) => {
                        next_weights[v_idx].store(sum, Ordering::Relaxed);
                        if prev == 0 {
                            next_nodes.push(v);
                        }
                    }
                    None => {
                        hit_overflow = true;
                    }
                }
                Ok(())
            })?;
        if hit_overflow {
            return Ok(None);
        }
    }
    Ok(Some(next_nodes))
}

/// Filter `next_nodes` (all distinct) through `PreparedNodeFilter` (`NodeBytecode`)
/// in `BATCH_ROWS` chunks, zeroing `next_weights[v]` for rejected nodes.
fn filter_next_frontier(
    ctx: ExecCtx<'_>,
    target: &NodeTarget<'_>,
    next_nodes: Vec<NodeId>,
    next_weights: &[AtomicU64],
) -> Result<Vec<NodeId>> {
    if target.unfiltered() || next_nodes.is_empty() {
        return Ok(next_nodes);
    }
    let span = next_weights.len();
    let budget = ParallelBudget {
        est_work_units: u64::try_from(next_nodes.len()).unwrap_or(u64::MAX),
        min_chunk: 64,
        max_chunk: BATCH_ROWS,
    };

    if let Some(kept) = parallel::run_chunks_parallel(
        ctx,
        &next_nodes,
        budget,
        PER_WORKER_DP_BYTES,
        Vec::new(),
        |worker_ctx, source| {
            let mut filter = PreparedNodeFilter::prepare(worker_ctx, target)?;
            let mut local_kept = Vec::new();
            source.for_each_chunk(worker_ctx.graph, |chunk| {
                worker_ctx.graph.cancel_tick()?;
                filter_chunk(
                    worker_ctx,
                    chunk,
                    &mut filter,
                    next_weights,
                    span,
                    &mut local_kept,
                )
            })?;
            Ok(local_kept)
        },
        |all, mut part| {
            all.append(&mut part);
            Ok(())
        },
    )? {
        return Ok(kept);
    }

    let mut filter = PreparedNodeFilter::prepare(ctx, target)?;
    let mut kept = Vec::with_capacity(next_nodes.len());
    for chunk in next_nodes.chunks(BATCH_ROWS) {
        ctx.graph.cancel_tick()?;
        filter_chunk(ctx, chunk, &mut filter, next_weights, span, &mut kept)?;
    }
    Ok(kept)
}

fn filter_chunk(
    ctx: ExecCtx<'_>,
    chunk: &[NodeId],
    filter: &mut PreparedNodeFilter<'_>,
    next_weights: &[AtomicU64],
    span: usize,
    kept: &mut Vec<NodeId>,
) -> Result<()> {
    let mut mask = SelectionMask::all_set(chunk.len());
    filter.filter_batch(ctx, chunk, &mut mask)?;
    for (i, &v) in chunk.iter().enumerate() {
        if mask.is_set(i) {
            kept.push(v);
        } else {
            let idx = slot_in(v, span)?;
            next_weights[idx].store(0, Ordering::Relaxed);
        }
    }
    Ok(())
}

/// Sum final path multiplicities over `curr_nodes`, multiplying by
/// `terminal.degree` when the last hop was degree-folded.
fn sum_final_counts(
    ctx: ExecCtx<'_>,
    curr_nodes: &[NodeId],
    curr_weights: &[AtomicU64],
    terminal: Option<&ProvenHop>,
) -> Result<u128> {
    let span = curr_weights.len();
    let mut total = 0u128;
    if let Some(term) = terminal {
        let tallies = WalkTallies::default();
        for chunk in curr_nodes.chunks(BATCH_ROWS) {
            ctx.graph.cancel_tick()?;
            let guards = ctx.graph.base().adj_read_guards();
            for &v in chunk {
                let v_idx = slot_in(v, span)?;
                let w = curr_weights[v_idx].load(Ordering::Relaxed);
                let deg = term.degree_with_guards(&guards, v, &tallies);
                let add = u128::from(w)
                    .checked_mul(u128::from(deg))
                    .ok_or_else(|| Error::execution("count overflow"))?;
                total = total
                    .checked_add(add)
                    .ok_or_else(|| Error::execution("count overflow"))?;
            }
        }
    } else {
        for chunk in curr_nodes.chunks(BATCH_ROWS) {
            ctx.graph.cancel_tick()?;
            for &v in chunk {
                let v_idx = slot_in(v, span)?;
                let w = curr_weights[v_idx].load(Ordering::Relaxed);
                total = total
                    .checked_add(u128::from(w))
                    .ok_or_else(|| Error::execution("count overflow"))?;
            }
        }
    }
    Ok(total)
}

/// Attempt to answer an acyclic fixed-length chain count via `O(|E|)`
/// hop-by-hop count DP.
///
/// Returns:
/// - `Ok(Some(count))` when DP proved soundness, stayed within memory and `u64`
///   weight bounds, and any degree-folded proofs remained valid;
/// - `Ok(None)` when DP cleanly declines (ineligible shape, pool refusal, `u64`
///   overflow, or mid-pass proof invalidation);
/// - `Err(e)` on cancellation, `u128` count overflow, or internal error.
pub(crate) fn try_chain_dp_count(
    ctx: ExecCtx<'_>,
    entry: &CountEntry<'_>,
    chain: &Chain<'_>,
    match_mode: MatchMode,
) -> Result<Option<u128>> {
    let Some(plan) = ChainDpPlan::prove(ctx, chain, match_mode) else {
        return Ok(None);
    };

    let (start_target, hop_start) = if plan.head.is_some() {
        (&chain.hops[0].target, 1usize)
    } else {
        (&chain.start, 0usize)
    };
    let hop_end = if plan.terminal.is_some() {
        chain.hops.len() - 1
    } else {
        chain.hops.len()
    };

    let start_stream = entry.scan_target_stream(start_target)?;
    if start_stream.is_empty() || plan.span == 0 {
        if !plan.is_still_valid(ctx.graph) {
            return Ok(None);
        }
        #[cfg(test)]
        test_hooks::record_engagement();
        return Ok(Some(0));
    }

    // Charge both dense weight arrays (curr_weights, next_weights) and
    // worst-case dense frontier Vec<NodeId> storage (curr_nodes, next_nodes).
    let bytes_per_node = (size_of::<u64>() + size_of::<NodeId>()) as u64;
    let dp_bytes = u64::try_from(plan.span)
        .ok()
        .and_then(|s| s.checked_mul(2))
        .and_then(|s| s.checked_mul(bytes_per_node));
    let Some(dp_bytes) = dp_bytes else {
        return Ok(None);
    };
    let Some(_charge) = WorkspaceCharge::try_retain_with(|| dp_bytes) else {
        return Ok(None);
    };

    let mut curr_weights = alloc_atomic_weights(plan.span);
    let mut next_weights = alloc_atomic_weights(plan.span);

    let mut curr_nodes = seed_frontier(
        ctx,
        &start_stream,
        start_target,
        plan.head.as_ref(),
        &curr_weights,
    )?;

    for hop_idx in hop_start..hop_end {
        if curr_nodes.is_empty() {
            break;
        }
        let hop = &chain.hops[hop_idx];
        let Some(next_nodes) = expand_hop(
            ctx,
            hop_idx,
            hop,
            &plan.hop_types[hop_idx],
            &curr_nodes,
            &curr_weights,
            &next_weights,
        )?
        else {
            return Ok(None);
        };
        let next_nodes = filter_next_frontier(ctx, &hop.target, next_nodes, &next_weights)?;
        std::mem::swap(&mut curr_weights, &mut next_weights);
        curr_nodes = next_nodes;
    }

    let total = if curr_nodes.is_empty() {
        0
    } else {
        sum_final_counts(ctx, &curr_nodes, &curr_weights, plan.terminal.as_ref())?
    };

    if !plan.is_still_valid(ctx.graph) {
        return Ok(None);
    }

    #[cfg(test)]
    test_hooks::record_engagement();

    Ok(Some(total))
}

#[cfg(test)]
pub(crate) use test_hooks::{chain_dp_engagements, with_chain_dp_disabled};

#[cfg(test)]
mod test_hooks {
    use std::cell::Cell;

    thread_local! {
        static DISABLED: Cell<bool> = const { Cell::new(false) };
        static ENGAGEMENTS: Cell<u64> = const { Cell::new(0) };
    }

    pub(super) fn is_disabled() -> bool {
        DISABLED.with(Cell::get)
    }

    pub(super) fn record_engagement() {
        ENGAGEMENTS.with(|c| c.set(c.get() + 1));
    }

    /// Test-only hook to disable acyclic-chain count DP on the current thread
    /// (restored on drop, panic-safe) for differential parity and A/B timing.
    pub(crate) fn with_chain_dp_disabled<R>(f: impl FnOnce() -> R) -> R {
        struct Reset(bool);
        impl Drop for Reset {
            fn drop(&mut self) {
                DISABLED.with(|c| c.set(self.0));
            }
        }
        let prev = DISABLED.with(|c| c.replace(true));
        let _guard = Reset(prev);
        f()
    }

    /// Return the cumulative number of `chain_dp` engagements on the current thread.
    pub(crate) fn chain_dp_engagements() -> u64 {
        ENGAGEMENTS.with(Cell::get)
    }
}
