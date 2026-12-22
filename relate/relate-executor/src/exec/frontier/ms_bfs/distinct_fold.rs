//! Zero-row MS-BFS popcount / streaming `DISTINCT` fold.
//!
//! Answers ungrouped distinct-endpoint counts directly from 64-lane MS-BFS
//! bitmasks without materializing `(source, target)` pairs or intermediate rows:
//!
//! - **Shape A (`consumed_after = 2`):**
//!   `MATCH <pattern> [WHERE ...] WITH DISTINCT <1 or 2 endpoint vars> RETURN <counts>`
//! - **Shape B (`consumed_after = 1`):**
//!   `MATCH <pattern> [WHERE ...] RETURN <count(DISTINCT start) / count(DISTINCT target)>`
//!
//! Two pattern families are served:
//! 1. Flat 1-state quantified var-length patterns (`ms_bfs::eligible`), and
//! 2. Fixed-length chains (`hops.len() >= 2`) whose edge uniqueness is proved
//!    either by `REPEATABLE ELEMENTS`, pairwise-disjoint hop relationship types,
//!    or `k == 2` with `start <> target`.

use std::ops::ControlFlow;

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Error, NodeId, Result, Value};
use relate_ir::{classify_aggregate, AggregateKind, Clause, Expr, MatchMode, Projection};
use relate_names::SmallName;

use crate::ctx::ExecCtx;
use crate::exec::agg_fold::{FoldedResult, FoldedReturn};
use crate::exec::graph_stats::GraphStats;
use crate::exec::kernels::matcher::{compile_chain_in_scope, Chain, CrossSlotFilter};
use crate::exec::kernels::memo::Memoized;
use crate::exec::kernels::program::{NodePred, NodeTarget};
use crate::exec::match_folds::FoldCtx;
use crate::exec::pushdown::{flatten_and_owned, match_scope, Residual};
use crate::exec::scope::seed_is_scope_only;
use crate::exec::QueryResult;
use crate::exec::{parallel, parallel_budget};
use crate::metrics::FrontierCounters;
use crate::overlay::ExecGraph;
use crate::row::Row;
use crate::store::RelTypes;

use super::super::frontier::{walk_budget_exceeded, FRONTIER_WALK_BUDGET};
use super::super::frontier_match::{compile_frontier, BoundaryPair, Consumer, FrontierContract};
use super::super::frontier_run::{record_run, seeds, single_quantified};
use super::super::frontier_tables::arms;
use super::{
    eligible, slot_in, slot_of, span_fits, sweep_chunk, MsBfsWorkspace, SeedLookup, LANES,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FoldMetric {
    Pairs,
    DistinctStart,
    DistinctTarget,
}

struct DistinctFoldPlan {
    consumed_after: usize,
    columns: Vec<(String, FoldMetric)>,
}

/// Which endpoint variables `WITH DISTINCT` projects and their output aliases.
enum WithProjected {
    Both { start: String, target: String },
    StartOnly(String),
    TargetOnly(String),
}

/// Decode Shape A (`[WITH DISTINCT ..., RETURN ...]`) or Shape B
/// (`[RETURN count(DISTINCT ...)]`) against the pattern's boundary variables.
fn decode_distinct_fold(
    tail: &[Clause],
    start_var: Option<&SmallName>,
    target_var: Option<&SmallName>,
) -> Option<DistinctFoldPlan> {
    if start_var.is_some() && start_var == target_var {
        return None;
    }
    match tail {
        [with_clause, ret_clause] => decode_shape_a(with_clause, ret_clause, start_var, target_var),
        [ret_clause] => decode_shape_b(ret_clause, start_var, target_var),
        _ => None,
    }
}

fn decode_shape_a(
    with_clause: &Clause,
    ret_clause: &Clause,
    start_var: Option<&SmallName>,
    target_var: Option<&SmallName>,
) -> Option<DistinctFoldPlan> {
    let Clause::With {
        distinct: true,
        group_by: None,
        items: with_items,
        order: with_order,
        skip: None,
        limit: None,
        where_clause: None,
        ..
    } = with_clause
    else {
        return None;
    };
    if !with_order.is_empty() || with_items.is_empty() || with_items.len() > 2 {
        return None;
    }
    let mut start_alias: Option<String> = None;
    let mut target_alias: Option<String> = None;
    for (idx, item) in with_items.iter().enumerate() {
        let Expr::Variable(v) = &item.expr else {
            return None;
        };
        if start_var.is_some_and(|s| s == v) {
            if start_alias.is_some() {
                return None;
            }
            start_alias = Some(item.output_name(idx));
        } else if target_var.is_some_and(|t| t == v) {
            if target_alias.is_some() {
                return None;
            }
            target_alias = Some(item.output_name(idx));
        } else {
            return None;
        }
    }
    let projected = match (start_alias, target_alias) {
        (Some(start), Some(target)) if start != target => WithProjected::Both { start, target },
        (Some(start), None) => WithProjected::StartOnly(start),
        (None, Some(target)) => WithProjected::TargetOnly(target),
        (Some(_), Some(_)) | (None, None) => return None,
    };

    let ret_items = plain_return_items(ret_clause)?;
    let mut columns = Vec::with_capacity(ret_items.len());
    for (idx, item) in ret_items.iter().enumerate() {
        let metric = decode_shape_a_metric(&item.expr, &projected)?;
        columns.push((item.output_name(idx), metric));
    }
    Some(DistinctFoldPlan {
        consumed_after: 2,
        columns,
    })
}

/// Decode `count([DISTINCT] var)` into `(var, distinct)`.
fn count_over_var(expr: &Expr) -> Option<(&SmallName, bool)> {
    let Expr::Function {
        name,
        distinct,
        args,
    } = expr
    else {
        return None;
    };
    if name.with_str(classify_aggregate) != Some(AggregateKind::Count) {
        return None;
    }
    let [Expr::Variable(v)] = args.as_slice() else {
        return None;
    };
    Some((v, *distinct))
}

fn decode_shape_a_metric(expr: &Expr, projected: &WithProjected) -> Option<FoldMetric> {
    if matches!(expr, Expr::CountStar) {
        return Some(match projected {
            WithProjected::Both { .. } => FoldMetric::Pairs,
            WithProjected::StartOnly(_) => FoldMetric::DistinctStart,
            WithProjected::TargetOnly(_) => FoldMetric::DistinctTarget,
        });
    }
    let (v, distinct) = count_over_var(expr)?;
    match projected {
        WithProjected::Both { start, target } => {
            if *v == start.as_str() {
                Some(if distinct {
                    FoldMetric::DistinctStart
                } else {
                    FoldMetric::Pairs
                })
            } else if *v == target.as_str() {
                Some(if distinct {
                    FoldMetric::DistinctTarget
                } else {
                    FoldMetric::Pairs
                })
            } else {
                None
            }
        }
        WithProjected::StartOnly(start) => {
            (*v == start.as_str()).then_some(FoldMetric::DistinctStart)
        }
        WithProjected::TargetOnly(target) => {
            (*v == target.as_str()).then_some(FoldMetric::DistinctTarget)
        }
    }
}

fn decode_shape_b(
    ret_clause: &Clause,
    start_var: Option<&SmallName>,
    target_var: Option<&SmallName>,
) -> Option<DistinctFoldPlan> {
    let ret_items = plain_return_items(ret_clause)?;
    let mut columns = Vec::with_capacity(ret_items.len());
    for (idx, item) in ret_items.iter().enumerate() {
        let (v, true) = count_over_var(&item.expr)? else {
            return None;
        };
        let metric = if start_var.is_some_and(|s| s == v) {
            FoldMetric::DistinctStart
        } else if target_var.is_some_and(|t| t == v) {
            FoldMetric::DistinctTarget
        } else {
            return None;
        };
        columns.push((item.output_name(idx), metric));
    }
    Some(DistinctFoldPlan {
        consumed_after: 1,
        columns,
    })
}

fn plain_return_items(clause: &Clause) -> Option<&[Projection]> {
    let Clause::Return {
        distinct: false,
        group_by: None,
        items,
        order,
        skip: None,
        limit: None,
    } = clause
    else {
        return None;
    };
    if !order.is_empty() || items.is_empty() {
        return None;
    }
    Some(items)
}

/// Streaming popcount accumulator shared by both the quantified-varlen and
/// fixed-chain MS-BFS distinct folds.
struct PopcountAcc {
    pair_count: u128,
    distinct_src: u128,
    distinct_dst: u128,
    chunk_reached_srcs: u64,
    reached_targets: Option<(WorkspaceCharge, Vec<u64>)>,
    needs_pairs: bool,
    needs_distinct_src: bool,
}

impl PopcountAcc {
    fn estimated_bytes(span: usize, columns: &[(String, FoldMetric)]) -> u64 {
        if columns
            .iter()
            .any(|(_, m)| *m == FoldMetric::DistinctTarget)
        {
            u64::try_from(span.div_ceil(64)).map_or(u64::MAX, |w| w.saturating_mul(8))
        } else {
            0
        }
    }

    fn new(span: usize, columns: &[(String, FoldMetric)]) -> Result<Self> {
        let needs_pairs = columns.iter().any(|(_, m)| *m == FoldMetric::Pairs);
        let needs_distinct_src = columns.iter().any(|(_, m)| *m == FoldMetric::DistinctStart);
        let needs_distinct_dst = columns
            .iter()
            .any(|(_, m)| *m == FoldMetric::DistinctTarget);
        let reached_targets = if needs_distinct_dst {
            let words = span.div_ceil(64);
            let charge = WorkspaceCharge::retain_with(|| {
                u64::try_from(words).map_or(u64::MAX, |w| w.saturating_mul(8))
            })?;
            Some((charge, vec![0u64; words]))
        } else {
            None
        };
        Ok(Self {
            pair_count: 0,
            distinct_src: 0,
            distinct_dst: 0,
            chunk_reached_srcs: 0,
            reached_targets,
            needs_pairs,
            needs_distinct_src,
        })
    }

    fn begin_chunk(&mut self) {
        self.chunk_reached_srcs = 0;
    }

    #[inline]
    fn record(&mut self, target: NodeId, lanes: u64) {
        if lanes == 0 {
            return;
        }
        if self.needs_pairs {
            self.pair_count += u128::from(lanes.count_ones());
        }
        if self.needs_distinct_src {
            self.chunk_reached_srcs |= lanes;
        }
        if let Some((_, ref mut bits)) = self.reached_targets {
            let idx = target as usize;
            let word = idx >> 6;
            let bit = 1u64 << (idx & 63);
            if (bits[word] & bit) == 0 {
                bits[word] |= bit;
                self.distinct_dst += 1;
            }
        }
    }

    fn end_chunk(&mut self) {
        if self.needs_distinct_src {
            self.distinct_src += u128::from(self.chunk_reached_srcs.count_ones());
        }
        self.chunk_reached_srcs = 0;
    }

    fn metric(&self, metric: FoldMetric) -> u128 {
        match metric {
            FoldMetric::Pairs => self.pair_count,
            FoldMetric::DistinctStart => self.distinct_src,
            FoldMetric::DistinctTarget => self.distinct_dst,
        }
    }

    fn merge(&mut self, other: Self) {
        self.pair_count += other.pair_count;
        self.distinct_src += other.distinct_src;
        if let (Some((_, ref mut dst)), Some((_, src))) =
            (&mut self.reached_targets, other.reached_targets)
        {
            for (d, s) in dst.iter_mut().zip(src.iter()) {
                let newly = *s & !*d;
                if newly != 0 {
                    *d |= *s;
                    self.distinct_dst += u128::from(newly.count_ones());
                }
            }
        }
    }
}

fn build_return(
    graph: &ExecGraph<'_>,
    plan: &DistinctFoldPlan,
    count: impl Fn(FoldMetric) -> u128,
) -> Option<FoldedReturn> {
    let mut cols = Vec::with_capacity(plan.columns.len());
    let mut vals = Vec::with_capacity(plan.columns.len());
    let mut out_row = Row::new();
    for (name, metric) in &plan.columns {
        let n = i64::try_from(count(*metric)).ok()?;
        let val = Value::Int(n);
        cols.push(name.clone());
        vals.push(val.clone());
        out_row.insert(name.clone(), val);
    }
    Some(FoldedReturn {
        result: FoldedResult::Returned(QueryResult::intermediate(cols, vec![vals], graph.stats())),
        rows: vec![out_row],
        consumed_after: plan.consumed_after,
        // Reachability bitmasks never count the walks that reach a node.
        matched_rows: None,
        operator: None,
    })
}

/// Zero-row MS-BFS popcount fold rung on the fold ladder (`match_folds::RUNGS`).
pub(crate) fn try_fold_ms_bfs_distinct(ctx: &FoldCtx<'_>) -> Result<Option<FoldedReturn>> {
    if super::super::frontier_stood_down(ctx.graph.base()) {
        return Ok(None);
    }
    let [entering] = ctx.rows else {
        return Ok(None);
    };
    if !seed_is_scope_only(entering, ctx.value_scope) {
        return Ok(None);
    }
    let Some(Clause::Match { match_mode, .. }) = ctx.clauses.first() else {
        return Ok(None);
    };
    let [pattern] = ctx.patterns else {
        return Ok(None);
    };
    if single_quantified(ctx.graph.base(), ctx.patterns).is_some() {
        return try_fold_quantified(ctx, *match_mode, entering);
    }
    try_fold_fixed_chain(ctx, pattern, *match_mode, entering)
}

/// Arm 1: flat 1-state quantified var-length pattern via `sweep_chunk`.
fn try_fold_quantified(
    ctx: &FoldCtx<'_>,
    match_mode: MatchMode,
    entering: &Row,
) -> Result<Option<FoldedReturn>> {
    let [pattern] = ctx.patterns else {
        return Ok(None);
    };
    let Some((start_node, target_node)) = pattern.boundary_nodes() else {
        return Ok(None);
    };
    let Some(plan) = decode_distinct_fold(
        ctx.tail,
        start_node.variable.as_ref(),
        target_node.variable.as_ref(),
    ) else {
        return Ok(None);
    };
    let conjuncts = ctx.where_clause.map(flatten_and_owned).unwrap_or_default();
    let stats = GraphStats::new(ctx.graph.base(), ctx.params);
    let Ok(contract) = compile_frontier(
        ctx.graph.base(),
        ctx.patterns,
        match_mode,
        &conjuncts,
        std::slice::from_ref(entering),
        Consumer::DistinctEndpoints {
            pair: BoundaryPair::Unconstrained,
        },
        &stats,
        ctx.params,
    ) else {
        return Ok(None);
    };
    if !eligible(&contract, ctx.graph) {
        return Ok(None);
    }

    let exec_ctx = ExecCtx::new(ctx.graph, ctx.params).with_value_scope(ctx.value_scope);
    let scope = match_scope(ctx.graph, entering, ctx.patterns);
    let residual = Residual::complete(&conjuncts, &scope);
    let seed_list = seeds(exec_ctx, &contract, entering, &residual)?;
    if seed_list.is_empty() {
        #[cfg(test)]
        {
            super::record_engagement();
            crate::exec::kernels::kernel_engaged();
        }
        return Ok(build_return(ctx.graph, &plan, |_| 0));
    }

    let resolved = arms(ctx.graph, &contract.nfa);
    let types = &resolved[0][0].types;
    let pair = contract.consumer.pair();

    #[cfg(test)]
    {
        super::record_engagement();
        crate::exec::kernels::kernel_engaged();
    }

    let span = slot_of(ctx.graph.node_id_bound())?;
    let per_worker = MsBfsWorkspace::estimated_bytes(span)
        .saturating_add(PopcountAcc::estimated_bytes(span, &plan.columns));
    let per_chunk_edges = parallel_budget::rel_types_incidences(
        ctx.graph.base(),
        types,
        contract.nfa.transitions[0].direction,
    );
    let budget = parallel_budget::ms_bfs_budget(seed_list.len(), LANES, per_chunk_edges);
    if let Some(Some(acc)) = parallel::run_chunks_parallel(
        exec_ctx,
        &seed_list,
        budget,
        per_worker,
        None::<PopcountAcc>,
        |worker_ctx, source| {
            let mut ws = MsBfsWorkspace::new(worker_ctx.graph)?;
            let mut acc = PopcountAcc::new(ws.span, &plan.columns)?;
            let mut target_prepared = None;
            source.for_each_chunk(worker_ctx.graph, |chunk| {
                sweep_distinct_chunk(
                    worker_ctx,
                    &mut ws,
                    &contract,
                    types,
                    chunk,
                    pair,
                    &contract.target,
                    &mut target_prepared,
                    &mut acc,
                )
            })?;
            Ok(acc)
        },
        |total, worker_acc| {
            match total {
                None => *total = Some(worker_acc),
                Some(acc) => acc.merge(worker_acc),
            }
            Ok(())
        },
    )? {
        return Ok(build_return(ctx.graph, &plan, |m| acc.metric(m)));
    }

    let mut ws = MsBfsWorkspace::new(ctx.graph)?;
    let mut acc = PopcountAcc::new(ws.span, &plan.columns)?;
    let mut target_prepared = None;

    for chunk in seed_list.chunks(LANES) {
        sweep_distinct_chunk(
            exec_ctx,
            &mut ws,
            &contract,
            types,
            chunk,
            pair,
            &contract.target,
            &mut target_prepared,
            &mut acc,
        )?;
    }
    Ok(build_return(ctx.graph, &plan, |m| acc.metric(m)))
}

/// One chunk of the quantified arm's distinct fold: the sweep with its
/// arrival fold recorded into `acc` — a lane's arrival first admitted
/// per the pair ([`BoundaryPair::lanes`] drops or keeps the lane whose
/// seed the endpoint is), then through the target's memoized admission —
/// the one per-chunk body the parallel rung's worker loop and the
/// sequential fallback share.
#[allow(clippy::too_many_arguments)]
fn sweep_distinct_chunk<'a>(
    ctx: ExecCtx<'_>,
    ws: &mut MsBfsWorkspace,
    contract: &FrontierContract<'_>,
    types: &RelTypes,
    chunk: &[NodeId],
    pair: BoundaryPair,
    target: &'a NodeTarget<'a>,
    target_prepared: &mut Option<<Memoized<&'a NodeTarget<'a>> as NodePred>::Prepared>,
    acc: &mut PopcountAcc,
) -> Result<()> {
    let target = Memoized(target);
    acc.begin_chunk();
    let lookup = SeedLookup::from_seeds(chunk);
    let _ = sweep_chunk(
        ws,
        ctx.graph,
        contract,
        types,
        chunk,
        |seed| Ok(pair.admits(seed, seed)),
        |v, mut emit_lanes, _active| {
            emit_lanes = pair.lanes(emit_lanes, lookup.self_bit(v));
            if emit_lanes == 0 {
                return Ok(ControlFlow::Continue(()));
            }
            if target.admits(target_prepared, ctx, v)? {
                acc.record(v, emit_lanes);
            }
            Ok(ControlFlow::Continue(()))
        },
    )?;
    acc.end_chunk();
    Ok(())
}

/// Arm 2: fixed-length chain (`hops.len() >= 2`) via level-by-level 64-lane
/// bitmask propagation.
fn try_fold_fixed_chain(
    ctx: &FoldCtx<'_>,
    pattern: &relate_ir::PathPattern,
    match_mode: MatchMode,
    entering: &Row,
) -> Result<Option<FoldedReturn>> {
    if !span_fits(ctx.graph) {
        return Ok(None);
    }
    let conjuncts = ctx.where_clause.map(flatten_and_owned).unwrap_or_default();
    let Some(chain) = compile_chain_in_scope(pattern, &conjuncts, ctx.value_scope) else {
        return Ok(None);
    };
    if chain.hops.len() < 2 || chain.hops.iter().any(|h| h.expand_into.is_some()) {
        return Ok(None);
    }
    let last_slot = chain.hops.len();
    let pair = match chain.cross_filters.as_slice() {
        [] => BoundaryPair::Unconstrained,
        [CrossSlotFilter::SlotPred(pred)] if pred.is_node_neq_pair(0, last_slot) => {
            BoundaryPair::Distinct
        }
        _ => return Ok(None),
    };
    let start_var = chain.start.pattern.variable.as_ref();
    let target_var = chain
        .hops
        .last()
        .and_then(|h| h.target.pattern.variable.as_ref());
    let Some(plan) = decode_distinct_fold(ctx.tail, start_var, target_var) else {
        return Ok(None);
    };

    let hop_types: Vec<RelTypes> = chain
        .hops
        .iter()
        .map(|h| ctx.graph.rel_types_of(h.rel))
        .collect();
    if match_mode == MatchMode::DifferentRelationships && !fixed_chain_edge_unique(&hop_types, pair)
    {
        return Ok(None);
    }

    let exec_ctx = ExecCtx::new(ctx.graph, ctx.params).with_value_scope(ctx.value_scope);
    let scope = match_scope(ctx.graph, entering, ctx.patterns);
    let residual = Residual::complete(&conjuncts, &scope);
    let seed_list = crate::exec::kernels::scan_segment(exec_ctx, &chain.start, &residual)?;
    if seed_list.is_empty() {
        #[cfg(test)]
        {
            super::record_engagement();
            crate::exec::kernels::kernel_engaged();
        }
        return Ok(build_return(ctx.graph, &plan, |_| 0));
    }
    let span = slot_of(ctx.graph.node_id_bound())?;
    if seed_list.len() < 2 && span > (1 << 16) {
        return Ok(None);
    }

    #[cfg(test)]
    {
        super::record_engagement();
        crate::exec::kernels::kernel_engaged();
    }

    let per_worker = MsBfsWorkspace::estimated_bytes(span)
        .saturating_add(PopcountAcc::estimated_bytes(span, &plan.columns));
    let budget = parallel_budget::ms_bfs_chain_budget(
        ctx.graph,
        seed_list.len(),
        LANES,
        &chain.hops,
        &hop_types,
    );
    if let Some(Some(acc)) = parallel::run_chunks_parallel(
        exec_ctx,
        &seed_list,
        budget,
        per_worker,
        None::<PopcountAcc>,
        |worker_ctx, source| {
            let mut ws = MsBfsWorkspace::new(worker_ctx.graph)?;
            let mut acc = PopcountAcc::new(ws.span, &plan.columns)?;
            let mut hop_prepared: Vec<_> = (0..chain.hops.len()).map(|_| None).collect();
            source.for_each_chunk(worker_ctx.graph, |chunk| {
                acc.begin_chunk();
                sweep_fixed_chain_chunk(
                    worker_ctx,
                    &mut ws,
                    &chain,
                    &hop_types,
                    &mut hop_prepared,
                    chunk,
                    pair,
                    &mut acc,
                )?;
                acc.end_chunk();
                Ok(())
            })?;
            Ok(acc)
        },
        |total, worker_acc| {
            match total {
                None => *total = Some(worker_acc),
                Some(acc) => acc.merge(worker_acc),
            }
            Ok(())
        },
    )? {
        return Ok(build_return(ctx.graph, &plan, |m| acc.metric(m)));
    }

    let mut ws = MsBfsWorkspace::new(ctx.graph)?;
    let mut acc = PopcountAcc::new(ws.span, &plan.columns)?;
    let mut hop_prepared: Vec<_> = (0..chain.hops.len()).map(|_| None).collect();

    for chunk in seed_list.chunks(LANES) {
        acc.begin_chunk();
        sweep_fixed_chain_chunk(
            exec_ctx,
            &mut ws,
            &chain,
            &hop_types,
            &mut hop_prepared,
            chunk,
            pair,
            &mut acc,
        )?;
        acc.end_chunk();
    }
    Ok(build_return(ctx.graph, &plan, |m| acc.metric(m)))
}

/// Edge-uniqueness proof for fixed-length chains under `DIFFERENT RELATIONSHIPS`:
/// either all hop type filters are pairwise disjoint, or `k == 2` with
/// `start <> target` (which makes reusing the same edge impossible).
fn fixed_chain_edge_unique(hop_types: &[RelTypes], pair: BoundaryPair) -> bool {
    if hop_types.len() == 2 && pair == BoundaryPair::Distinct {
        return true;
    }
    crate::exec::chain_dp::hops_pairwise_disjoint(hop_types)
}

#[allow(clippy::too_many_arguments)]
fn sweep_fixed_chain_chunk<'a>(
    ctx: ExecCtx<'_>,
    ws: &mut MsBfsWorkspace,
    chain: &'a Chain<'a>,
    hop_types: &[RelTypes],
    hop_prepared: &mut [Option<<Memoized<&'a NodeTarget<'a>> as NodePred>::Prepared>],
    chunk_seeds: &[NodeId],
    pair: BoundaryPair,
    acc: &mut PopcountAcc,
) -> Result<()> {
    ws.reset();
    let view = ctx.graph;
    for (lane, &seed) in chunk_seeds.iter().enumerate() {
        let idx = slot_in(seed, ws.span)?;
        ws.frontier[idx] = 1u64 << lane;
        ws.frontier_nodes.push(seed);
    }

    let mut edge_visits = 0u64;
    let mut cells = chunk_seeds.len() as u64;
    let mut endpoints = 0u64;
    let last_hop = chain.hops.len() - 1;

    for (h, (hop, types)) in chain.hops.iter().zip(hop_types).enumerate() {
        if ws.frontier_nodes.is_empty() {
            break;
        }
        if edge_visits > FRONTIER_WALK_BUDGET {
            return Err(walk_budget_exceeded());
        }
        view.cancel_tick()?;

        for i in 0..ws.frontier_nodes.len() {
            let u = ws.frontier_nodes[i];
            let u_idx = u as usize;
            let u_lanes = ws.frontier[u_idx];
            ws.frontier[u_idx] = 0;
            if u_lanes == 0 {
                continue;
            }
            if edge_visits > FRONTIER_WALK_BUDGET {
                return Err(walk_budget_exceeded());
            }
            view.cancel_tick()?;

            view.try_for_each_hop_resolved::<Error>(u, hop.traverse, types, |_rid, v| {
                edge_visits += 1;
                if edge_visits > FRONTIER_WALK_BUDGET {
                    return Err(walk_budget_exceeded());
                }
                let v_idx = slot_in(v, ws.span)?;
                if ws.next[v_idx] == 0 {
                    ws.next_nodes.push(v);
                }
                ws.next[v_idx] |= u_lanes;
                Ok(())
            })?;
        }
        ws.frontier_nodes.clear();

        let pred = Memoized(&hop.target);
        let prepared = &mut hop_prepared[h];

        if h == last_hop {
            let lookup = SeedLookup::from_seeds(chunk_seeds);
            for v in ws.next_nodes.drain(..) {
                let v_idx = v as usize;
                let mask = pair.lanes(ws.next[v_idx], lookup.self_bit(v));
                ws.next[v_idx] = 0;
                if mask == 0 {
                    continue;
                }
                if hop.target.unfiltered() || pred.admits(prepared, ctx, v)? {
                    let count = u64::from(mask.count_ones());
                    cells += count;
                    endpoints += count;
                    acc.record(v, mask);
                }
            }
        } else {
            if !hop.target.unfiltered() {
                let mut write = 0usize;
                for read in 0..ws.next_nodes.len() {
                    let v = ws.next_nodes[read];
                    if pred.admits(prepared, ctx, v)? {
                        ws.next_nodes[write] = v;
                        write += 1;
                    } else {
                        ws.next[v as usize] = 0;
                    }
                }
                ws.next_nodes.truncate(write);
            }
            for &v in &ws.next_nodes {
                cells += u64::from(ws.next[v as usize].count_ones());
            }
            std::mem::swap(&mut ws.frontier, &mut ws.next);
            std::mem::swap(&mut ws.frontier_nodes, &mut ws.next_nodes);
        }
    }

    record_run(FrontierCounters {
        edge_visits,
        levels: chain.hops.len() as u64 + 1,
        endpoints,
        cells,
        ..Default::default()
    });
    Ok(())
}
