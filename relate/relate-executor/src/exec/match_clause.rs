//! `MATCH` clause driver: the operator ladder that picks how a clause
//! runs (batch chain, contracted kernel, or this module's row loop), the
//! row loop itself, the OPTIONAL-miss null binder, and the per-pattern
//! loop. The
//! predicate-filter policy the row loop consults lives one module down,
//! in `predicates`; the one engine fork each per-path dispatch routes
//! through lives in [`super::one_path`]; the LABS-348 hub join the
//! multi-pattern loop tries at its pattern-0→pattern-1 boundary lives
//! in [`super::hub_join`]. The classic walker's terminal named-path
//! binder ([`super::named_path::bind_named_path`]) lives beside its one
//! caller in `named_path`, so this driver's reads stay strictly downward.

use std::cell::Cell;

use relate_core::Result;
use relate_ir::{Clause, Expr, MatchMode, PathPattern};
use relate_planner::MatchStrategy;

use crate::ctx::ExecCtx;
use crate::eval::candidate_passes;
use crate::exec::{ordered_distinct, ordered_source};
use crate::frontier_decline::FrontierDeclineReason;
use crate::metrics::KernelRung;
use crate::overlay::ExecGraph;
use crate::row::{Row, RowRung};
use crate::UsedSet;

use super::batch::try_scan_filter_batch_into;
use super::frontier::frontier_run::{try_frontier_rows, FrontierRows};
use super::frontier::ms_bfs::BatchExistsOutcome;
use super::hash_join::hash_join_answer;
use super::kernels;
use super::ladder_facts::{
    declining_to_walker, LadderFacts, LadderRun, MatchClauseInputs, MatchOperator,
};
use super::match_stage_cache::{MatchStageCache, ScopeCache};
use super::one_path::{match_one_path, ResolvedPatterns};
use super::pattern_policies::{
    binds_a_null_in_any, fold_rows, MatchReduce, MatchTail, ReduceSink, RowFold,
};
use super::pushdown::{flatten_and_owned, MatchCap, Residual};
use super::rider::Rider;
use super::sink::{finish_match_row, SinkProjection};
use super::tracked_fold::TrackedFold;

/// The pattern-0→pattern-1 boundary: the second pattern's turn in the loop
/// is where the hub join is tried, with the loop's own pattern-0 rows as
/// side A.
const HUB_JOIN_BOUNDARY: usize = 1;

/// Run one `MATCH` clause the folds declined down the operator ladder:
/// the distinct facet read (ADR-0956, one narrow shape the ordered index
/// serves with one node per key) first, then the frontier family
/// (ADR-0478), then the batch scan/filter/
/// project chain (ADR-0468), then the contracted kernels (ADR-0473),
/// then the per-row walker below — the first operator that takes the
/// clause owns it, and every decline falls through unchanged to the
/// walker. The frontier rung sits first on its own gate: it serves the
/// quantified shapes every rung below structurally declines, and its
/// answer-shape proof reads the statement's suffix (`suffix`) — the
/// capped and distinct-endpoint consumers ride plain caps and sink
/// projections the shared gate below excludes, so it cannot live behind
/// that gate. The two rungs below share one admission gate, computed
/// once: no cap and no sink projection, because a cap's and a sink's
/// semantics live in the walker. The plain limit cap is the gate's one
/// exception: it yields to a specialized operator for exactly the shapes
/// that operator proves, while the distinct and ordered caps never
/// yield. The batch chain takes the cap's want as its halt (LABS-1452):
/// it stops scanning once that many kept rows exist, so a `LIMIT` over a
/// scan reads one batch, not the graph; the contracted kernel takes
/// it as its rows-mode halt (LABS-990, ADR-0524) — the want rides, the
/// kernel's final collection stops at it, and a shape the kernel
/// declines keeps the cap at the walker, whose sink applies it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_match_operator_ladder(
    ctx: ExecCtx<'_>,
    mut rows: Vec<Row>,
    clause: MatchClauseInputs<'_>,
    mut cap: Option<MatchCap<'_>>,
    projection: Option<&SinkProjection<'_>>,
    suffix: &[Clause],
    fold: Option<&dyn RowFold>,
    planned_strategy: Option<&MatchStrategy>,
    cache: Option<&MatchStageCache<'_>>,
) -> Result<LadderRun> {
    let MatchClauseInputs {
        optional,
        match_mode,
        patterns,
        where_clause,
    } = clause;
    // A name an earlier clause bound to null matches nothing in any pattern
    // of this clause (REL8-2023 issue 34; `pattern_policies::binds_a_null`),
    // so a plain `MATCH` loses such a row here, before any rung — the
    // frontier rung runs ahead of the per-row walker, and its own `optional`
    // gate keeps the optional form out of every specialized rung, where the
    // walker's per-row pad emits the null-extended row.
    if !optional {
        rows.retain(|row| !binds_a_null_in_any(patterns, row));
    }

    // ADR-0956: a distinct facet page over an ordered range index reads one
    // node per key; it claims one narrow shape and so runs ahead of the rungs.
    let bare = cap.is_none() && fold.is_none();
    if let Some(run) = ordered_distinct::facet_page(ctx, &rows, clause, bare, projection, suffix)? {
        return Ok(run);
    }

    // ADR-0737 / ADR-0749: partition join candidates once from the planner's strategy
    // into pre-frontier (when cost-based selection chose a join/WCOJ ahead of
    // FrontierNfa/kernels) and post-kernel fallback.
    let schedule = join_schedule(planned_strategy);
    if let Some(trial) = schedule.before_frontier {
        let reduce = build_match_reduce(
            ctx.params,
            patterns,
            where_clause,
            rows.len(),
            cap.as_ref(),
            projection,
            fold,
        );
        if let Some(rows) = try_join_ladder(
            std::slice::from_ref(&trial),
            ctx,
            &rows,
            clause,
            cap.as_mut(),
            projection,
            reduce.as_ref(),
        )? {
            return Ok(LadderRun {
                rows,
                facts: LadderFacts::walker(),
            });
        }
    }
    // The frontier family's rung (ADR-0478): the quantified-path shapes
    // with a pair-shaped answer contract — the capped emission, the
    // distinct-endpoint answer — over the BFS that collapses the trail
    // enumeration. Every decline falls through to the ladder below with
    // the cap and projection untouched.
    let frontier_stood_down = super::frontier::frontier_stood_down(ctx.graph.base());
    let frontier_decline = if let Some(reason) =
        cache.and_then(|c| c.declines.frontier.declined(frontier_stood_down))
    {
        reason
    } else {
        match try_frontier_rows(
            ctx,
            &rows,
            optional,
            match_mode,
            patterns,
            where_clause,
            suffix,
            projection,
            fold,
        )? {
            FrontierRows::Served(rows) => {
                return Ok(LadderRun {
                    rows,
                    facts: LadderFacts {
                        operator: MatchOperator::Rung(KernelRung::FrontierNfa),
                        frontier_decline: None,
                    },
                })
            }
            FrontierRows::Declined { reason, structural } => {
                if let Some(c) = cache {
                    c.declines
                        .frontier
                        .record(frontier_stood_down, structural, reason);
                }
                reason
            }
        }
    };
    // Batched correlated `EXISTS` / `NOT EXISTS` over a single-node `MATCH`
    // via 64-lane MS-BFS, streaming directly into `projection` / `fold`.
    let ms_bfs_stood_down = super::frontier::frontier_family_stood_down(ctx.graph.base());
    if !cache.is_some_and(|c| c.declines.ms_bfs_match.is_declined(ms_bfs_stood_down)) {
        let mut batched_out = Vec::new();
        let mut batched_retained = ctx.graph.retain_bytes(0)?;
        match super::frontier::ms_bfs::try_match_exists_batch(
            ctx,
            &rows,
            optional,
            patterns,
            where_clause,
            cap.is_some(),
            projection,
            fold,
            |landed| {
                batched_retained.add_row(ctx.graph, landed.values())?;
                batched_out.push(landed);
                Ok(())
            },
        )? {
            BatchExistsOutcome::Served => {
                Row::share_schemas(&mut batched_out);
                return Ok(LadderRun {
                    rows: batched_out,
                    facts: LadderFacts {
                        operator: MatchOperator::Rung(KernelRung::FrontierNfa),
                        frontier_decline,
                    },
                });
            }
            BatchExistsOutcome::StructuralDecline => {
                if let Some(c) = cache {
                    c.declines.ms_bfs_match.record(ms_bfs_stood_down, true, ());
                }
            }
            BatchExistsOutcome::RowDecline => {}
        }
    }
    // The one cap classification both rungs below read: the plain cap's
    // want, `Some` only for a plain cap. The gate admits the clause on
    // it and the kernel rung passes it as the rows mode's halt — one
    // read, so the two ends cannot drift (the ordered and distinct caps
    // answer `None` and keep the walker with their semantics intact).
    // A bare node scan under an ordered window belongs to the walker: its
    // start-node loop stops once the window is full, where a finished-
    // container rung would build a row for every candidate first.
    /// Why the walker claims this clause ahead of finished-container rungs.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum WalkerClaim {
        None,
        /// Bare node scan under an ordered top-k window (`ordered_source`).
        OrderedNodeScan,
        /// Single-hop relationship id-ordered or id-range scan (`rel_id_scan`).
        RelIdScan,
    }
    let walker_claim = if fold.is_some_and(|fold| {
        ordered_source::is_ordered_node_scan(
            ctx.graph,
            &rows,
            optional,
            patterns,
            where_clause,
            ctx.params,
            fold,
        )
    }) {
        WalkerClaim::OrderedNodeScan
    } else if super::rel_id_scan::claims_clause(
        ctx.graph,
        &rows,
        optional,
        patterns,
        where_clause,
        ctx.params,
        fold,
    ) {
        WalkerClaim::RelIdScan
    } else {
        WalkerClaim::None
    };
    let ordered_scan = walker_claim != WalkerClaim::None;
    let mut rung_rows = Vec::new();
    if let Some(facts) = try_chain_or_kernel_rung(
        ctx,
        &rows,
        clause,
        cap.as_ref(),
        ordered_scan,
        projection,
        suffix,
        fold,
        frontier_decline,
        &mut rung_rows,
    )? {
        return Ok(LadderRun {
            rows: rung_rows,
            facts,
        });
    }
    let reduce = build_match_reduce(
        ctx.params,
        patterns,
        where_clause,
        rows.len(),
        cap.as_ref(),
        projection,
        fold,
    );
    if let Some(rows) = try_join_ladder(
        schedule.after_kernels,
        ctx,
        &rows,
        clause,
        cap.as_mut(),
        projection,
        reduce.as_ref(),
    )? {
        return Ok(LadderRun {
            rows,
            facts: LadderFacts {
                operator: MatchOperator::Rung(KernelRung::Walker),
                frontier_decline,
            },
        });
    }
    // Every rung above declined: the per-row walk is this clause's.
    walk_clause(
        ctx,
        rows,
        clause,
        cap.as_mut(),
        projection,
        fold,
        cache,
        frontier_decline,
    )
}

/// The per-row walk of a clause every rung above declined, and the rung its
/// [`LadderRun`] carries (LABS-1117): the shortest-path route when it took any
/// of the clause's (pattern, row) evaluations inside that walk (ADR-0814), the
/// walker otherwise. A standalone clause carries no stage cache, so the one
/// `match_clause` would resolve for itself is built here, giving the route's
/// served fact a home the ladder can read.
#[allow(clippy::too_many_arguments)]
fn walk_clause(
    ctx: ExecCtx<'_>,
    rows: Vec<Row>,
    clause: MatchClauseInputs<'_>,
    cap: Option<&mut MatchCap<'_>>,
    projection: Option<&SinkProjection<'_>>,
    fold: Option<&dyn RowFold>,
    cache: Option<&MatchStageCache<'_>>,
    frontier_decline: Option<FrontierDeclineReason>,
) -> Result<LadderRun> {
    let MatchClauseInputs {
        optional,
        match_mode,
        patterns,
        where_clause,
    } = clause;
    let owned_stage;
    let stage = match cache {
        Some(stage) => stage,
        None => {
            owned_stage = MatchStageCache::new(ctx.graph, patterns, match_mode, where_clause);
            &owned_stage
        }
    };
    let rows = match_clause(
        ctx,
        rows,
        optional,
        match_mode,
        patterns,
        where_clause,
        cap,
        projection,
        fold,
        Some(stage),
    )?;
    let rung = if stage.resolved.route_served() {
        KernelRung::ShortestRoute
    } else {
        KernelRung::Walker
    };
    Ok(LadderRun {
        rows,
        facts: LadderFacts {
            operator: MatchOperator::Rung(rung),
            frontier_decline,
        },
    })
}

#[derive(Clone, Copy)]
enum JoinTrial<'a> {
    CrossClause { planned: bool },
    JunctionSplit { planned: bool },
    WcojIntersect(&'a relate_planner::CachedWcojPlan),
}

struct JoinSchedule<'a> {
    before_frontier: Option<JoinTrial<'a>>,
    after_kernels: &'static [JoinTrial<'static>],
}

fn join_schedule(planned: Option<&MatchStrategy>) -> JoinSchedule<'_> {
    const FALLBACK_CROSS: &[JoinTrial<'static>] = &[JoinTrial::CrossClause { planned: false }];
    const FALLBACK_JUNCTION: &[JoinTrial<'static>] = &[JoinTrial::JunctionSplit { planned: false }];
    const FALLBACK_BOTH: &[JoinTrial<'static>] = &[
        JoinTrial::CrossClause { planned: false },
        JoinTrial::JunctionSplit { planned: false },
    ];
    match planned {
        Some(MatchStrategy::HashJoinJunctionSplit) => JoinSchedule {
            before_frontier: Some(JoinTrial::JunctionSplit { planned: true }),
            after_kernels: FALLBACK_CROSS,
        },
        Some(MatchStrategy::HashJoinCrossClause) => JoinSchedule {
            before_frontier: Some(JoinTrial::CrossClause { planned: true }),
            after_kernels: FALLBACK_JUNCTION,
        },
        Some(MatchStrategy::WcojIntersect(cached)) => JoinSchedule {
            before_frontier: Some(JoinTrial::WcojIntersect(cached)),
            after_kernels: FALLBACK_BOTH,
        },
        Some(
            MatchStrategy::MorselPipeline
            | MatchStrategy::FrontierNfa
            | MatchStrategy::HashJoinTwoPattern
            | MatchStrategy::Walker,
        )
        | None => JoinSchedule {
            before_frontier: None,
            after_kernels: FALLBACK_BOTH,
        },
    }
}

fn build_match_reduce<'a>(
    params: &'a std::collections::BTreeMap<String, relate_core::Value>,
    patterns: &'a [PathPattern],
    where_clause: Option<&'a Expr>,
    input_rows: usize,
    cap: Option<&MatchCap<'_>>,
    projection: Option<&'a SinkProjection<'a>>,
    fold: Option<&'a dyn RowFold>,
) -> Option<MatchReduce<'a>> {
    let sink_filters = super::match_cap::sink_filters_clause(projection, cap, where_clause);
    (sink_filters || fold.is_some()).then_some(MatchReduce {
        sink: ReduceSink::select(projection, fold),
        patterns,
        where_clause,
        params,
        single_input: input_rows == 1,
    })
}

#[allow(clippy::too_many_arguments)]
fn try_join_ladder<'a>(
    candidates: &[JoinTrial<'a>],
    ctx: ExecCtx<'_>,
    rows: &[Row],
    clause: MatchClauseInputs<'_>,
    mut cap: Option<&mut MatchCap<'_>>,
    projection: Option<&SinkProjection<'_>>,
    reduce: Option<&MatchReduce<'_>>,
) -> Result<Option<Vec<Row>>> {
    for &candidate in candidates {
        let hit = match candidate {
            JoinTrial::CrossClause { planned } => {
                super::hash_join_cross::try_cross_clause_hash_join(
                    ctx,
                    rows,
                    clause,
                    cap.as_deref_mut(),
                    projection,
                    reduce,
                    planned,
                )?
            }
            JoinTrial::JunctionSplit { planned } => {
                super::hash_join_varlen::try_junction_split_hash_join(
                    ctx,
                    rows,
                    clause,
                    cap.as_deref_mut(),
                    projection,
                    reduce,
                    planned,
                )?
            }
            JoinTrial::WcojIntersect(cached) => {
                let mut out = Vec::new();
                let mut charge = ctx.graph.retain_bytes(0)?;
                let engaged = super::join::wcoj_entry::try_wcoj_intersect(
                    ctx,
                    rows,
                    clause,
                    cap.as_deref_mut(),
                    reduce,
                    cached,
                    |finished| {
                        charge.add_row(ctx.graph, finished.values())?;
                        out.push(finished);
                        Ok(std::ops::ControlFlow::Continue(()))
                    },
                )?;
                engaged.then_some(out)
            }
        };
        if let Some(out) = hit {
            return Ok(Some(out));
        }
    }
    Ok(None)
}

/// Whether `kernels::try_match_kernel` may serve this clause: without a
/// `plain_want` halt it materializes its whole match before returning, so
/// decline to the streaming walker ahead of a page-bounded fold.
fn kernel_admits(plain_want: Option<usize>, fold: Option<&dyn RowFold>) -> bool {
    plain_want.is_some() || !fold.is_some_and(|f| f.page_bound().is_some())
}

/// Try the ADR-0468 scan-filter batch chain, then `kernels::try_match_kernel`
/// (`MorselPipeline`), delivering produced rows into `fold` or appending them
/// to `out`.
#[allow(clippy::too_many_arguments)]
fn try_chain_or_kernel_rung(
    ctx: ExecCtx<'_>,
    rows: &[Row],
    clause: MatchClauseInputs<'_>,
    cap: Option<&MatchCap<'_>>,
    ordered_scan: bool,
    projection: Option<&SinkProjection<'_>>,
    suffix: &[Clause],
    fold: Option<&dyn RowFold>,
    frontier_decline: Option<FrontierDeclineReason>,
    out: &mut Vec<Row>,
) -> Result<Option<LadderFacts>> {
    let plain_want = cap.and_then(MatchCap::plain_want);
    let with_projection =
        projection.filter(|_| matches!(suffix.first(), Some(Clause::With { .. })));
    let shared_admits = (cap.is_none() || plain_want.is_some())
        && (projection.is_none() || with_projection.is_some())
        && !ordered_scan;
    let can_batch = shared_admits && projection.is_none();
    let can_kernel = shared_admits && kernel_admits(plain_want, fold);
    if !can_batch && !can_kernel {
        return Ok(None);
    }
    let facts = |operator| LadderFacts {
        operator,
        frontier_decline,
    };
    let mut emit = |batch: Vec<Row>| -> Result<()> {
        if let Some(fold) = fold {
            fold.offer_container(ctx.graph, batch)?;
        } else {
            out.extend(batch);
        }
        Ok(())
    };
    if can_batch
        && try_scan_filter_batch_into(ctx, rows, clause, plain_want, |batch| {
            emit(batch)?;
            Ok(if fold.is_some_and(RowFold::page_full) {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            })
        })?
    {
        return Ok(Some(facts(MatchOperator::BatchChain)));
    }
    if !can_kernel {
        return Ok(None);
    }
    // The kernel's error over a multi-element pattern is the walker's to
    // re-judge (`declining_to_walker`): the ladder ends at it.
    let kernel = declining_to_walker(
        clause.patterns,
        kernels::try_match_kernel(
            ctx,
            rows,
            clause.optional,
            clause.match_mode,
            clause.patterns,
            clause.where_clause,
            plain_want,
            with_projection,
        ),
    )?;
    let Some((kernel_out, rung)) = kernel else {
        return Ok(None);
    };
    emit(kernel_out)?;
    Ok(Some(facts(MatchOperator::Rung(rung))))
}

/// The dispatch layer's finished-container charge (ADR-0463, LABS-781):
/// the one bulk spelling every site that lands a finished container reads
/// — the SEARCH arm (its walker runs are per-candidate, so the
/// clause-level container is only whole — and only chargeable — at this
/// landing, and that arm charges it itself), the dispatcher's ladder arm
/// for the operators whose containers arrive uncharged (the ownership
/// predicate's `true` arms; the walker and the frontier rung charge at
/// their own emission points and arrive charged), and the ladder itself
/// for a rung's container headed to a [`RowFold`] that asks for the charge.
/// The refusal fires at ~the cap with the crossing row's honest figure.
pub(crate) fn charge_finished_container(graph: &ExecGraph<'_>, rows: &[Row]) -> Result<()> {
    let mut retained = graph.retain_bytes(0)?;
    for row in rows {
        retained.add_row(graph, row.values())?;
    }
    Ok(())
}

/// The one charge-then-fold for a fold that asks for a rung container's
/// retention: the container is held whole while it is folded, so the cap
/// sees it first. Every such fold spells its `offer_container` through this
/// helper (the stage chain and both bounded sinks), and a fold that does
/// not ask — the aggregation — keeps the default row-by-row fold.
pub(crate) fn charge_and_fold(
    fold: &dyn RowFold,
    graph: &ExecGraph<'_>,
    rows: Vec<Row>,
) -> Result<()> {
    charge_finished_container(graph, &rows)?;
    fold_rows(fold, graph, rows)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn match_clause(
    ctx: ExecCtx<'_>,
    rows: Vec<Row>,
    optional: bool,
    match_mode: MatchMode,
    patterns: &[PathPattern],
    where_clause: Option<&Expr>,
    mut cap: Option<&mut MatchCap<'_>>,
    projection: Option<&SinkProjection<'_>>,
    fold: Option<&dyn RowFold>,
    cache: Option<&MatchStageCache<'_>>,
) -> Result<Vec<Row>> {
    let ExecCtx { graph, params, .. } = ctx;
    let mut out = Vec::new();
    let mut out_retained = graph.retain_bytes(0)?;
    let owned_conjuncts;
    let conjuncts: &[Expr] = match cache {
        Some(c) => &c.conjuncts,
        None => {
            owned_conjuncts = where_clause.map(flatten_and_owned).unwrap_or_default();
            &owned_conjuncts
        }
    };
    let tracked = fold.map(|inner| TrackedFold {
        inner,
        emitted: Cell::new(false),
    });
    let active_fold: Option<&dyn RowFold> = tracked.as_ref().map(|t| t as &dyn RowFold);

    let reduce = build_match_reduce(
        params,
        patterns,
        where_clause,
        rows.len(),
        cap.as_deref(),
        projection,
        active_fold,
    );
    let owned_resolved;
    let resolved: &ResolvedPatterns<'_> = match cache {
        Some(c) => &c.resolved,
        None => {
            owned_resolved = ResolvedPatterns::resolve(graph, patterns, match_mode);
            &owned_resolved
        }
    };
    let local_scopes;
    let scopes: &ScopeCache = match cache {
        Some(c) => &c.scopes,
        None => {
            local_scopes = ScopeCache::default();
            &local_scopes
        }
    };
    let ms_bfs_stood_down = super::frontier::frontier_family_stood_down(graph.base());
    let batch_exists = if reduce.is_some()
        || cache.is_some_and(|c| c.declines.batch_exists.is_declined(ms_bfs_stood_down))
    {
        None
    } else {
        let prepared = super::frontier::ms_bfs::prepare_batch_exists(ctx, where_clause);
        if let Some(c) = cache {
            c.declines
                .batch_exists
                .record(ms_bfs_stood_down, prepared.is_none(), ());
        }
        prepared
    };

    for row in rows {
        graph.cancel_tick()?;
        if cap.as_ref().is_some_and(|c| c.full()) || fold.is_some_and(RowFold::page_full) {
            break;
        }
        if let Some(tracked) = &tracked {
            tracked.emitted.set(false);
        }
        let scope;
        let residual = if conjuncts.is_empty() {
            Residual::empty()
        } else {
            scope = scopes.get_or_insert(graph, &row, patterns);
            Residual::complete(conjuncts, &scope)
        };
        let mut matched = if binds_a_null_in_any(patterns, &row) {
            Vec::new()
        } else {
            match_paths(
                ctx,
                resolved,
                match_mode,
                row.clone(),
                &residual,
                cap.as_deref_mut(),
                reduce.as_ref(),
            )?
        };
        // A reduce already applied the inline predicates, the WHERE, and
        // any projection in the sink.
        if reduce.is_none() {
            let mut filtered = Vec::new();
            let used_batch = match batch_exists.as_ref() {
                Some(prepared) => super::frontier::ms_bfs::try_filter_rows_exists_batch(
                    ctx,
                    patterns,
                    prepared,
                    &mut matched,
                    |candidate| {
                        filtered.push(candidate);
                        Ok(())
                    },
                )?,
                None => false,
            };
            if !used_batch {
                filtered.reserve(matched.len());
                for candidate in matched {
                    if candidate_passes(graph, patterns, where_clause, &candidate, params)? {
                        filtered.push(candidate);
                    }
                }
            }
            matched = filtered;
        }
        // When streaming into a fold, matched rows were already offered inside
        // `match_paths` (without sink projection); an unmatched OPTIONAL row is
        // null-bound and offered directly here so no row is held.
        if let Some(tracked) = &tracked {
            debug_assert!(
                projection.is_none(),
                "folded MATCH/OPTIONAL MATCH offers raw rows without a sink projection"
            );
            if optional && !tracked.emitted.get() {
                let mut r = row;
                bind_pattern_nulls(&mut r, patterns);
                tracked.inner.offer(graph, r)?;
            }
            continue;
        }
        // Pick the rows first, land them once: the unmatched OPTIONAL
        // row (null-bound, projected when the clause carries a
        // projection) or the matched rows.
        let landing = if matched.is_empty() && optional {
            let mut r = row;
            bind_pattern_nulls(&mut r, patterns);
            vec![match projection {
                Some(projection) => finish_match_row(graph, &r, projection, params)?,
                None => r,
            }]
        } else {
            matched
        };
        for landed in landing {
            out_retained.add_row(graph, landed.values())?;
            out.push(landed);
        }
    }
    Row::share_schemas(&mut out);
    Ok(out)
}

pub(crate) fn bind_pattern_nulls(row: &mut Row, patterns: &[PathPattern]) {
    // The pattern-bound names, collected through the scope walk's
    // callback vocabulary (owned — the callback's reference is
    // higher-ranked, so it cannot escape into a borrowed list) into the
    // one list the rung build reads.
    let mut bound_names: Vec<String> = Vec::new();
    for pattern in patterns {
        super::scope::for_each_pattern_bound_name(pattern, &mut |name| {
            bound_names.push(name.to_string());
        });
    }
    // The null-binding rung: this row's schema plus every pattern-bound
    // name it does not already hold, in the canonical bound-name walk's
    // order — built through the one per-row rung constructor
    // ([`RowRung::past`], its own append accounting, never a hand-built
    // row-keys list), stamped with one null per appended name. A name
    // the row already binds keeps its value.
    let rung = RowRung::past(row, bound_names.iter().map(|name| Some(name.as_str())));
    row.stamp_nulls(&rung);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn match_paths(
    ctx: ExecCtx<'_>,
    resolved: &ResolvedPatterns<'_>,
    match_mode: MatchMode,
    row: Row,
    residual: &Residual<'_>,
    mut cap: Option<&mut MatchCap<'_>>,
    reduce: Option<&MatchReduce<'_>>,
) -> Result<Vec<Row>> {
    // LABS-348: the base row, kept for the pattern-0→pattern-1
    // boundary's hub-join attempt below — the join's shape gate reads
    // the incoming row's bindings and its side-B enumeration seeds from
    // it. The join is the two-pattern comma join and declines at its
    // first check unless `patterns.len() == 2`, so that one width gates
    // both this keep-alive clone and the boundary call: a single-pattern
    // match (the common shape) and a three-pattern clause pay no clone
    // for a join that cannot engage.
    let patterns = resolved.paths();
    let hub_join = patterns.len() == 2;
    let base = hub_join.then(|| row.clone());
    let mut current = vec![(row, UsedSet::default())];
    let account = relate_core::tokens::workspace_accounting();
    let mut batch = relate_core::tokens::WorkspaceCharge::retain_with(|| {
        crate::workspace::binding_bytes(&current)
    })?;
    let last = patterns.len().saturating_sub(1);
    for (pi, (p, filters)) in resolved.iter().enumerate() {
        // LABS-348: at the pattern-0→pattern-1 boundary, try the hub
        // join — the two-pattern comma join through one shared hub
        // intersects at the hub instead of re-expanding pattern 1 for
        // every pattern-0 row (the nested loop re-applies the side
        // filter per row: the measured adversarial shape paid 25M store
        // touches for 250k result rows). `current` here is this loop's
        // own pattern-0 output — exactly the plain-side rows the join's
        // former private enumeration produced (same base row, same
        // fresh used-set, same residual, no cap or reduce riding a
        // non-last pattern, the set carried) — so a decline falls
        // through to the nested loop below already holding them: the
        // old Seeded/DeclinedWithoutSeed handshake is true by
        // construction. `base` is Some exactly when `hub_join` holds
        // (the guard above), the same fact the join's own first check
        // reads.
        if let (HUB_JOIN_BOUNDARY, Some(base)) = (pi, base.as_ref()) {
            if let Some(out) = hash_join_answer(
                ctx,
                patterns,
                match_mode,
                base,
                &current,
                residual,
                reduce,
                cap.as_deref_mut(),
            )? {
                return Ok(out);
            }
        }
        let mut next = Vec::new();
        let mut next_charge = relate_core::tokens::WorkspaceCharge::empty();
        let mut next_meter = crate::workspace::BindingMeter::default();
        // Draining `current` keeps its allocation until the loop ends.
        // `batch` stays reserved across that overlap and is released when
        // `next_charge` replaces it, after `current` has been dropped.
        let last_pat = pi == last;
        // The tail is pattern-level, not row-level: decided once per
        // pattern, here where its values are decided (F-1-11) — the last
        // pattern finishes its rows (the reduce when the clause sink
        // projects here, the used-rel carry dropped), every earlier
        // pattern carries its used-set forward.
        let tail = if last_pat {
            MatchTail::Finish { reduce }
        } else if p.is_shortest_path_function {
            MatchTail::Restore
        } else {
            MatchTail::Carry
        };
        // The shortest-path function's used-set restore is pattern-level,
        // like the tail (F-1-11): only patterns before the last restore
        // the entering row's set, so the predicate is decided once per
        // pattern and the common case clones nothing per row. The tail
        // carries it too (`MatchTail::Restore`), the one spelling of the
        // carry-restore-or-drop decision ([`MatchTail::store_row`]'s),
        // never a second `!last_pat` encoding kept in hand-in-sync.
        let keep_used = matches!(tail, MatchTail::Restore);
        // A comma list's earlier pattern completes its own path, never the
        // clause's match: its walk defers a raising conjunct like any
        // partial bind (`Completion`), and the last pattern's walk, or the
        // clause's completion filter, decides it on a finished row.
        let residual = &residual.for_pattern(last_pat);
        // LABS-801: the pattern's rel-type filters arrive resolved with
        // it, from the caller's widest loop.
        for (r, used) in current {
            ctx.graph.cancel_tick()?;
            if last_pat && tail.halted(cap.as_deref()) {
                break;
            }
            let prior_used = keep_used.then(|| used.clone());
            let seed_used =
                if match_mode == MatchMode::RepeatableElements || p.is_shortest_path_function {
                    UsedSet::default()
                } else {
                    used
                };
            let mut matched = {
                // The last pattern owns the cap/reduce and finishes its
                // rows (the used-rel carry dropped); every earlier pattern
                // carries `used` forward. The tail is decided once per
                // pattern (see the hoist above); only the cap's reborrow
                // is per-row.
                let mut rider = if last_pat {
                    cap.as_deref_mut().map(Rider::Cap)
                } else {
                    None
                };
                match_one_path(
                    ctx,
                    p,
                    filters,
                    r,
                    seed_used,
                    match_mode,
                    residual,
                    rider.as_mut(),
                    tail,
                )?
            };
            if let Some(prior_used) = &prior_used {
                for (_, used) in &mut matched {
                    *used = prior_used.clone();
                }
            }
            if account {
                for (row, used) in &matched {
                    next_meter.push(row, used.len());
                }
                next_charge.resize(next_meter.bytes)?;
                relate_core::tokens::peak_hold(relate_core::tokens::peak_families::EXPAND);
            }
            next.extend(matched);
        }
        if match_mode == MatchMode::RepeatableElements {
            for (_, used) in &mut next {
                used.clear();
            }
            if account {
                next_charge.resize_with(|| crate::workspace::binding_bytes(&next))?;
                relate_core::tokens::peak_hold(relate_core::tokens::peak_families::EXPAND);
            }
        }
        current = next;
        batch = next_charge;
        if current.is_empty() {
            return Ok(Vec::new());
        }
    }
    drop(batch);
    Ok(current.into_iter().map(|(r, _)| r).collect())
}
