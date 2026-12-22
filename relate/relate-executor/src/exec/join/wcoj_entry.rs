//! Counting-mode and push-streaming row-emitting entry points for WCOJ
//! multi-way CSR `Intersect` (ADR-0749) and per-clause-group multi-`MATCH`
//! WCOJ fusion.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::ControlFlow;

use relate_core::{NodeId, Result};
use relate_ir::{
    classify_aggregate, AggregateKind, Clause, Expr, MatchMode, PathPattern, Projection,
};
use relate_planner::{collect_fused_wcoj_run, plan_wcoj_fused, FusedWcojRun, WcojPlan};

use crate::ctx::ExecCtx;
use crate::exec::agg_fold::FoldedReturn;
use crate::exec::graph_stats::GraphStats;
use crate::exec::kernels::count_fold_tail_consuming;
use crate::exec::ladder_facts::MatchClauseInputs;
use crate::exec::parallel::run_chunks_parallel;
use crate::exec::parallel_budget::{avg_hop_degree, wcoj_budget};
use crate::exec::pattern_policies::{MatchReduce, MatchTail};
use crate::exec::profiling::count_neighbor_walks;
use crate::exec::pushdown::{match_scope_refs, MatchCap};
use crate::exec::scope::Scope;
use crate::pattern_walk::node_candidates;
use crate::row::Row;
use crate::UsedSet;

use super::csr_intersect::CsrCache;
use super::intersect::{
    note_wcoj_engaged, wcoj_disabled, CompiledWcoj, WcojReadAccess, WcojSink, WcojState,
};

fn wcoj_counted_return<'c>(
    clause: Option<&'c Clause>,
    patterns: &[&PathPattern],
) -> Option<&'c Projection> {
    let Some(Clause::Return {
        distinct: false,
        group_by: None,
        items,
        order,
        skip: None,
        limit: None,
    }) = clause
    else {
        return None;
    };
    let ([item], true) = (items.as_slice(), order.is_empty()) else {
        return None;
    };
    match &item.expr {
        Expr::CountStar => Some(item),
        Expr::Function {
            name,
            distinct: false,
            args,
        } if name.with_str(classify_aggregate) == Some(AggregateKind::Count) => {
            let [Expr::Variable(var)] = args.as_slice() else {
                return None;
            };
            let is_pattern_var = patterns.iter().any(|p| {
                p.nodes.iter().any(|n| n.variable.as_ref() == Some(var))
                    || p.rels.iter().any(|r| r.variable.as_ref() == Some(var))
            });
            is_pattern_var.then_some(item)
        }
        _ => None,
    }
}

/// Resolve the fused WCOJ run and vertex elimination plan for `clauses[clause_idx..]`,
/// reusing the planner-cached [`relate_planner::CachedWcojPlan`] on `ctx` when
/// available and its vertices are disjoint from `bound`, falling back to
/// [`collect_fused_wcoj_run`] for unplanned contexts (nested subqueries, unit tests).
pub(crate) fn resolve_fused_wcoj<'a>(
    ctx: ExecCtx<'a>,
    clauses: &'a [Clause],
    clause_idx: usize,
    bound: &HashSet<String>,
) -> Option<(FusedWcojRun<'a>, Cow<'a, WcojPlan>)> {
    if let Some(cached) = ctx.wcoj_plan(clause_idx) {
        if cached.is_disjoint_from(bound) {
            if let Some(run) =
                FusedWcojRun::from_clauses(&clauses[clause_idx..], cached.clause_count)
            {
                return Some((run, Cow::Borrowed(&cached.plan)));
            }
        }
    }
    let stats = GraphStats::new(ctx.graph.base(), ctx.params);
    collect_fused_wcoj_run(&clauses[clause_idx..], bound, &stats)
        .map(|(run, plan)| (run, Cow::Owned(plan)))
}

/// Execute a WCOJ count over a stream of candidate chunks, constructing one
/// [`WcojState`] and acquiring per-chunk [`WcojReadAccess`] via
/// [`WcojReadAccess::for_chunk`] (shared by both parallel workers and the
/// serial fallback).
fn run_counted_chunks<'a>(
    ctx: ExecCtx<'a>,
    program: &CompiledWcoj<'a>,
    residual_scope: HashSet<String>,
    for_each_chunk: impl FnOnce(&mut dyn FnMut(&[NodeId]) -> Result<()>) -> Result<()>,
) -> Result<u128> {
    let n_verts = program.levels.len();
    let n_edges = program.edge_vars.len();
    let prepared_bytecodes = program.prepare_bytecodes(ctx)?;
    let cache = CsrCache::new(ctx.graph)?;
    let mut total = 0u128;
    let store_reads = {
        let mut state = WcojState {
            ctx,
            program,
            prepared_bytecodes,
            cache,
            seen_scratch: UsedSet::default(),
            bound_nodes: vec![0; n_verts],
            bound_rels: vec![0; n_edges],
            used_rels: Vec::with_capacity(n_edges),
            residual_scope,
            sink: WcojSink::Count { total: &mut total },
        };
        for_each_chunk(&mut |chunk| {
            let access = WcojReadAccess::for_chunk(ctx.graph, state.program);
            state.run_chunk(chunk, access)
        })?;
        state.cache.store_reads
    };
    count_neighbor_walks(store_reads);
    Ok(total)
}

/// Shared chunked-parallel WCOJ fold driver used by ungrouped counting
/// (`try_fold_wcoj_count`) and grouped counting (`wcoj_grouped`).
///
/// Computes root candidates, first-hop degree, parallel budget, and residual
/// scope once, then dispatches chunks through [`run_chunks_parallel`] (with
/// per-worker `WorkspaceCharge` for `CsrCache`) or serial 128-node chunks.
#[allow(clippy::too_many_arguments)]
pub(super) fn run_wcoj_parallel_fold<T: Send>(
    ctx: ExecCtx<'_>,
    entering: &Row,
    run: &FusedWcojRun<'_>,
    program: &CompiledWcoj<'_>,
    init: T,
    run_worker: impl Fn(
            ExecCtx<'_>,
            &CompiledWcoj<'_>,
            HashSet<String>,
            &mut dyn FnMut(&mut dyn FnMut(&[NodeId]) -> Result<()>) -> Result<()>,
        ) -> Result<T>
        + Sync,
    merge: impl FnMut(&mut T, T) -> Result<()>,
) -> Result<T> {
    let (pi, ni) = program.start_occ;
    let empty = Row::new();
    let candidates = node_candidates(
        ctx.graph,
        &run.patterns[pi].nodes[ni],
        &empty,
        ctx.params,
        &program.all_conjuncts,
    )?;

    let residual_scope = match_scope_refs(ctx.graph, entering, run.patterns.iter().copied());
    let first_hop_deg = program
        .levels
        .get(1)
        .and_then(|lvl| lvl.back_edges.first())
        .map_or(1, |be| {
            let rel_types = program.types.resolved(be.type_slot);
            avg_hop_degree(
                ctx.graph.base(),
                &run.patterns[pi].nodes[ni],
                rel_types,
                be.dir,
            )
        });
    let budget = wcoj_budget(candidates.len(), first_hop_deg, program.levels.len());
    let per_worker_bytes = super::csr_intersect::max_csr_cache_retained_bytes();
    if let Some(merged) = run_chunks_parallel(
        ctx,
        &candidates,
        budget,
        per_worker_bytes,
        init,
        |worker_ctx, source| {
            let _worker_charge = relate_core::tokens::WorkspaceCharge::retain(per_worker_bytes)?;
            let mut feed = |on_chunk: &mut dyn FnMut(&[NodeId]) -> Result<()>| {
                source.for_each_chunk(worker_ctx.graph, on_chunk)
            };
            run_worker(worker_ctx, program, residual_scope.clone(), &mut feed)
        },
        merge,
    )? {
        return Ok(merged);
    }

    const SERIAL_CHUNK_SIZE: usize = 128;
    let mut feed = |on_chunk: &mut dyn FnMut(&[NodeId]) -> Result<()>| {
        for chunk in candidates.chunks(SERIAL_CHUNK_SIZE) {
            on_chunk(chunk)?;
        }
        Ok(())
    };
    run_worker(ctx, program, residual_scope, &mut feed)
}

/// Counting-mode WCOJ entry point for one or more consecutive plain `MATCH`
/// clauses followed by ungrouped `RETURN count(*)` / `RETURN count(v)` or
/// grouped `RETURN <keys>, count(*) [ORDER BY ...] [SKIP ...] [LIMIT ...]`.
pub(crate) fn try_fold_wcoj_count(
    ctx: ExecCtx<'_>,
    rows: &[Row],
    clauses: &[Clause],
    scope: Scope<'_>,
) -> Result<Option<FoldedReturn>> {
    if wcoj_disabled() {
        return Ok(None);
    }
    let [entering] = rows else {
        return Ok(None);
    };
    if entering.iter().next().is_some() {
        return Ok(None);
    }

    let empty_bound = HashSet::new();
    let Some((run, plan)) = resolve_fused_wcoj(ctx, clauses, 0, &empty_bound) else {
        return Ok(None);
    };
    let k = run.clause_count;
    let Some(item) = wcoj_counted_return(clauses.get(k), &run.patterns) else {
        return super::wcoj_grouped::try_fold_wcoj_grouped(
            ctx, entering, clauses, &run, &plan, scope,
        );
    };
    let Some(program) = CompiledWcoj::compile(ctx, &run.patterns, &run.where_clauses, &plan)?
    else {
        return Ok(None);
    };

    note_wcoj_engaged();

    let total = run_wcoj_parallel_fold(
        ctx,
        entering,
        &run,
        &program,
        0u128,
        |worker_ctx, prog, scope, feed| run_counted_chunks(worker_ctx, prog, scope, feed),
        |acc, part| {
            *acc = acc.saturating_add(part);
            Ok(())
        },
    )?;

    Ok(count_fold_tail_consuming(ctx.graph, total, item, k))
}

/// Shared row-emitting WCOJ driver over flattened `patterns`, `where_clauses`,
/// and `plan`. Streams every matched and reduced row directly into `on_row`
/// (never accumulating an intermediate `Vec<Row>`).
#[allow(clippy::too_many_arguments)]
fn run_wcoj_rows<'a>(
    ctx: ExecCtx<'a>,
    entering: &'a Row,
    patterns: &[&'a PathPattern],
    where_clauses: &[&Expr],
    plan: &WcojPlan,
    cap: Option<&mut MatchCap<'_>>,
    reduce: Option<&'a MatchReduce<'a>>,
    mut on_row: impl FnMut(Row) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    let Some(program) = CompiledWcoj::compile(ctx, patterns, where_clauses, plan)? else {
        return Ok(false);
    };

    note_wcoj_engaged();

    let n_verts = program.levels.len();
    let n_edges = program.edge_vars.len();
    let prepared_bytecodes = program.prepare_bytecodes(ctx)?;
    let residual_scope = match_scope_refs(ctx.graph, entering, patterns.iter().copied());
    let cache = CsrCache::new(ctx.graph)?;
    let mut state = WcojState {
        ctx,
        program: &program,
        prepared_bytecodes,
        cache,
        seen_scratch: UsedSet::default(),
        bound_nodes: vec![0; n_verts],
        bound_rels: vec![0; n_edges],
        used_rels: Vec::with_capacity(n_edges),
        residual_scope,
        sink: WcojSink::Rows {
            entering,
            tail: MatchTail::Finish { reduce },
            cap,
            on_row: &mut on_row,
        },
    };
    state.run(patterns)?;
    count_neighbor_walks(state.cache.store_reads);

    Ok(true)
}

/// Push-streaming fused multi-`MATCH` WCOJ entry point called from `match_arm.rs`
/// when `collect_fused_wcoj_run` admitted a prefix of consecutive plain `MATCH`
/// clauses.
pub(crate) fn try_wcoj_intersect_fused<'a>(
    ctx: ExecCtx<'a>,
    rows: &'a [Row],
    run: &FusedWcojRun<'a>,
    plan: &WcojPlan,
    cap: Option<&mut MatchCap<'_>>,
    reduce: Option<&'a MatchReduce<'a>>,
    on_row: impl FnMut(Row) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    if wcoj_disabled() {
        return Ok(false);
    }
    let [entering] = rows else {
        return Ok(false);
    };
    run_wcoj_rows(
        ctx,
        entering,
        &run.patterns,
        &run.where_clauses,
        plan,
        cap,
        reduce,
        on_row,
    )
}

/// Push-streaming single-clause WCOJ entry point inside `run_match_operator_ladder`.
///
/// Streams every matched and reduced row directly into `on_row` (never
/// accumulating an intermediate `Vec<Row>`), returning `Ok(true)` when WCOJ
/// handled the clause or `Ok(false)` when declined.
pub(crate) fn try_wcoj_intersect<'a>(
    ctx: ExecCtx<'a>,
    rows: &'a [Row],
    clause: MatchClauseInputs<'a>,
    cap: Option<&mut MatchCap<'_>>,
    reduce: Option<&'a MatchReduce<'a>>,
    cached: &relate_planner::CachedWcojPlan,
    on_row: impl FnMut(Row) -> Result<ControlFlow<()>>,
) -> Result<bool> {
    if wcoj_disabled() || clause.optional {
        return Ok(false);
    }
    let [entering] = rows else {
        return Ok(false);
    };

    let bound: HashSet<String> = entering.iter().map(|(k, _)| k.clone()).collect();
    let pat_refs: Vec<&PathPattern> = clause.patterns.iter().collect();
    let wheres: Vec<&Expr> = clause.where_clause.into_iter().collect();

    let cached_single =
        (cached.clause_count == 1 && cached.is_disjoint_from(&bound)).then_some(cached);
    let plan: Cow<'_, WcojPlan> = if let Some(cached) = cached_single {
        Cow::Borrowed(&cached.plan)
    } else {
        let stats = GraphStats::new(ctx.graph.base(), ctx.params);
        let total_edges: usize = clause.patterns.iter().map(|p| p.rels.len()).sum();
        let group = match clause.match_mode {
            MatchMode::RepeatableElements => None,
            MatchMode::DifferentRelationships if total_edges <= 1 => None,
            MatchMode::DifferentRelationships => Some(0u16),
        };
        let groups = vec![group; pat_refs.len()];
        let Some(plan) = plan_wcoj_fused(&pat_refs, &groups, &wheres, &bound, &stats) else {
            return Ok(false);
        };
        Cow::Owned(plan)
    };

    run_wcoj_rows(
        ctx, entering, &pat_refs, &wheres, &plan, cap, reduce, on_row,
    )
}
