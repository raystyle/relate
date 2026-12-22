//! The `MATCH` clause arm of the clause dispatcher: the `SEARCH` path, the
//! folded-`MATCH` fast paths, and the operator ladder with its consumers.
//! `dispatch.rs` owns the loop; this owns what one `MATCH` clause does and
//! hands the loop back one [`MatchArm`] for its loop-carried state.

use std::collections::HashSet;
use std::ops::ControlFlow;

use relate_core::Result;
use relate_ir::Clause;
use relate_planner::MatchStrategy;

use crate::ctx::ExecCtx;
use crate::eval::rows_logical_bytes;
use crate::metrics::{ParkedRecord, PlanMetricsSite};
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::agg_fold::FoldedResult;
use super::aggregate::EmptyKeylessAgg;
use super::classification::{ClassSlots, ProjectionFields};
use super::dispatch::ClauseCarrier;
use super::ladder_facts::{LadderFacts, LadderRun, MatchClauseInputs, MatchOperator};
use super::match_chain::{open_match_consumer, Landing, MatchConsumer};
use super::match_clause::{charge_finished_container, run_match_operator_ladder};
use super::match_folds::try_match_folds;
use super::pattern_policies::{MatchReduce, ReduceSink};
use super::profile_tick::{record_fused_clauses, StreamedClause};
use super::pushdown::{live_from, match_limit_cap, trim_rows};
use super::scope::Scope;
use super::search::search_match_clause;
use super::sink::sinkable_projection;
use super::{QueryResult, StageDelta};

pub(super) struct MatchArm<'a> {
    pub(super) carrier: ClauseCarrier<'a>,
    pub(super) last_result: Option<QueryResult>,
    pub(super) skip: usize,
    pub(super) ladder: Option<LadderFacts>,
    pub(super) streamed: Option<StreamedClause>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn exec_match_arm<'a>(
    ctx: ExecCtx<'a>,
    mut rows: Vec<Row>,
    clauses: &'a [Clause],
    i: usize,
    slots: &'a ClassSlots<'a>,
    scope: Scope<'_>,
    empty_keyless_agg: EmptyKeylessAgg,
    profile: Option<PlanMetricsSite<'a>>,
) -> Result<MatchArm<'a>> {
    let value_scope = ctx.value_scope();
    let planned_strategy = ctx.strategy(i);
    let ExecCtx { graph, params, .. } = ctx;
    let Clause::Match {
        optional,
        match_mode,
        patterns,
        where_clause,
        search,
        using_index: _,
        using_join: _,
    } = &clauses[i]
    else {
        unreachable!("exec_match_arm is dispatched on a MATCH clause")
    };
    let (optional, match_mode) = (*optional, *match_mode);
    if !rows.is_empty() {
        super::validate_match_patterns(patterns, params)?;
        super::closed_conjuncts::check_entering_row_closed_conjuncts(ctx, &clauses[i], i)?;
    }
    let mut out = MatchArm {
        carrier: ClauseCarrier::empty(),
        last_result: None,
        skip: 0,
        ladder: None,
        streamed: None,
    };
    if let Some(search) = search {
        let consumer = if optional {
            None
        } else {
            open_match_consumer(
                ctx.at_clause_offset(i),
                &clauses[i..],
                slots,
                i,
                scope,
                empty_keyless_agg,
                profile.map(|site| ParkedRecord::at(site, i)),
            )?
        };
        rows = search_match_clause(
            ctx,
            rows,
            MatchClauseInputs {
                optional,
                match_mode,
                patterns,
                where_clause: where_clause.as_ref(),
            },
            search,
            consumer.as_ref().map(MatchConsumer::as_fold),
        )?;
        out.ladder = Some(LadderFacts::walker());
        if let Some(consumer) = consumer {
            finish_consumer_landing(graph, &mut out, consumer, 0)?;
        } else {
            if let Some(live) = live_from(&clauses[i + 1..]) {
                trim_rows(graph, &mut rows, &live);
            }
            charge_finished_container(graph, &rows)?;
            out.carrier = ClauseCarrier::held(rows);
        }
    } else {
        // An expression subquery with outer bindings drops a keyless
        // aggregating `WITH` on empty input instead of emitting the phantom
        // identity row (`EmptyKeylessAgg::Drop`). Decline folded-MATCH fast
        // paths for that shape so `open_match_fold` (which honors
        // `EmptyKeylessAgg`) handles the stream instead.
        let skip_folds_for_empty_keyless_with = clauses
            .get(i + 1)
            .and_then(ProjectionFields::from_clause)
            .is_some_and(|fields| fields.drops_empty_keyless_agg(empty_keyless_agg));
        let wcoj_planned = matches!(planned_strategy, Some(MatchStrategy::WcojIntersect(_)))
            && !super::join::intersect::wcoj_disabled();
        let wcoj_folded = if !optional && wcoj_planned && !skip_folds_for_empty_keyless_with {
            super::join::wcoj_entry::try_fold_wcoj_count(
                ctx.at_clause_offset(i),
                &rows,
                &clauses[i..],
                scope,
            )?
        } else {
            None
        };
        let skip_folds_for_join =
            planned_strategy == Some(&MatchStrategy::HashJoinCrossClause) && !hash_join_disabled();
        let folded = if let Some(folded) = wcoj_folded {
            Some((folded, None))
        } else if !optional && !skip_folds_for_join && !skip_folds_for_empty_keyless_with {
            try_match_folds(graph, &rows, &clauses[i..], params, value_scope)?
        } else {
            None
        };
        match folded {
            Some((folded, rung)) => {
                rows = folded.rows;
                let returned_row_count = match &folded.result {
                    FoldedResult::Returned(result) => Some(result.rows.len() as u64),
                    FoldedResult::IntermediateWith => None,
                };
                match folded.result {
                    FoldedResult::Returned(result) => {
                        out.last_result = Some(result);
                    }
                    FoldedResult::IntermediateWith => {
                        scope.carry_into(&mut rows);
                    }
                }
                out.skip = folded.consumed_after;
                let operator = rung.map(MatchOperator::Rung).or(folded.operator);
                if let Some(operator) = operator {
                    out.ladder = Some(LadderFacts {
                        operator,
                        frontier_decline: None,
                    });
                }
                if folded.consumed_after > 0 {
                    let row_count = returned_row_count.unwrap_or(rows.len() as u64);
                    out.streamed = Some(StreamedClause {
                        rows: folded.matched_rows,
                        downstream: StageDelta::default(),
                    });
                    if let Some(site) = profile {
                        record_fused_clauses(
                            site,
                            i + 1,
                            i + folded.consumed_after,
                            Some(row_count),
                            rows_logical_bytes(&rows),
                        );
                    }
                }
                out.carrier = ClauseCarrier::held(rows);
            }
            None => {
                if !optional && wcoj_planned {
                    if let Some(fused_arm) = try_fused_wcoj_arm(
                        ctx,
                        &rows,
                        clauses,
                        i,
                        slots,
                        scope,
                        empty_keyless_agg,
                        profile,
                    )? {
                        return Ok(fused_arm);
                    }
                }
                let clause = MatchClauseInputs {
                    optional,
                    match_mode,
                    patterns,
                    where_clause: where_clause.as_ref(),
                };
                let tail = open_match_tail(
                    ctx,
                    clauses,
                    i,
                    &clause,
                    &rows,
                    slots,
                    scope,
                    empty_keyless_agg,
                    profile,
                )?;
                let mut ladder_facts = None;
                let landed =
                    run_and_land_tail(graph, tail, &clauses[i + 1..], 0, &mut out, |run_mode| {
                        let (cap, projection, fold) = match run_mode {
                            TailRun::Fold(fold) => (None, None, Some(fold)),
                            TailRun::Direct { cap, projection } => {
                                (cap.map(|c| *c), projection, None)
                            }
                        };
                        let LadderRun {
                            rows: ladder_rows,
                            facts,
                        } = run_match_operator_ladder(
                            ctx,
                            rows,
                            clause,
                            cap,
                            projection,
                            &clauses[i + 1..],
                            fold,
                            planned_strategy,
                            None,
                        )?;
                        ladder_facts = Some(facts);
                        Ok(Some(ladder_rows))
                    })?;
                out.ladder = ladder_facts;
                if matches!(landed, Some(TailLanded::Direct))
                    && ladder_facts
                        .is_some_and(|f| f.operator.hands_dispatch_a_finished_container())
                {
                    charge_finished_container(graph, out.carrier.probe())?;
                }
            }
        }
    }
    Ok(out)
}

enum MatchTailPlan<'a> {
    Consumer(Box<MatchConsumer<'a>>),
    Direct {
        cap: Option<Box<super::pushdown::MatchCap<'a>>>,
        projection: Option<Box<super::sink::SinkProjection<'a>>>,
    },
}

#[allow(clippy::too_many_arguments)]
fn open_match_tail<'a>(
    ctx: ExecCtx<'a>,
    clauses: &'a [Clause],
    last_idx: usize,
    clause: &MatchClauseInputs<'a>,
    entering: &[Row],
    slots: &'a ClassSlots<'a>,
    scope: Scope<'_>,
    empty_keyless_agg: EmptyKeylessAgg,
    profile: Option<PlanMetricsSite<'a>>,
) -> Result<MatchTailPlan<'a>> {
    let ExecCtx { graph, params, .. } = ctx;
    let tail_clauses = &clauses[last_idx + 1..];
    let cap = if clause.optional {
        None
    } else {
        match_limit_cap(
            tail_clauses,
            clause.patterns,
            clause.where_clause,
            graph,
            params,
            Some(entering),
        )?
    };
    if cap.is_none() {
        if let Some(consumer) = open_match_consumer(
            ctx.at_clause_offset(last_idx),
            &clauses[last_idx..],
            slots,
            last_idx,
            scope,
            empty_keyless_agg,
            profile.map(|site| ParkedRecord::at(site, last_idx)),
        )? {
            return Ok(MatchTailPlan::Consumer(Box::new(consumer)));
        }
    }
    let projection = clauses
        .get(last_idx + 1)
        .and_then(|next| sinkable_projection(graph, next))
        .map(Box::new);
    Ok(MatchTailPlan::Direct {
        cap: cap.map(Box::new),
        projection,
    })
}

enum TailRun<'a> {
    Fold(&'a dyn super::pattern_policies::RowFold),
    Direct {
        cap: Option<Box<super::pushdown::MatchCap<'a>>>,
        projection: Option<&'a super::sink::SinkProjection<'a>>,
    },
}

enum TailLanded {
    Consumer,
    Direct,
}

fn run_and_land_tail<'a>(
    graph: &ExecGraph<'_>,
    tail: MatchTailPlan<'a>,
    tail_clauses: &[Clause],
    skip_base: usize,
    out: &mut MatchArm<'a>,
    run: impl FnOnce(TailRun<'_>) -> Result<Option<Vec<Row>>>,
) -> Result<Option<TailLanded>> {
    match tail {
        MatchTailPlan::Consumer(consumer) => {
            if run(TailRun::Fold(consumer.as_fold()))?.is_none() {
                return Ok(None);
            }
            finish_consumer_landing(graph, out, *consumer, skip_base)?;
            Ok(Some(TailLanded::Consumer))
        }
        MatchTailPlan::Direct { cap, projection } => {
            let Some(mut rows) = run(TailRun::Direct {
                cap,
                projection: projection.as_deref(),
            })?
            else {
                return Ok(None);
            };
            finish_direct_landing(graph, out, &mut rows, projection.as_deref(), tail_clauses);
            Ok(Some(TailLanded::Direct))
        }
    }
}

fn finish_consumer_landing<'a>(
    graph: &ExecGraph<'_>,
    out: &mut MatchArm<'a>,
    consumer: MatchConsumer<'a>,
    skip_base: usize,
) -> Result<()> {
    let (
        observed,
        Landing {
            offered,
            consumed,
            kind,
        },
    ) = consumer.finish(graph)?;
    out.skip = skip_base + consumed;
    out.streamed = Some(StreamedClause {
        rows: Some(offered),
        downstream: observed.unwrap_or_default(),
    });
    out.carrier = ClauseCarrier::from_landing(kind);
    Ok(())
}

fn finish_direct_landing<'a>(
    graph: &ExecGraph<'_>,
    out: &mut MatchArm<'a>,
    rows: &mut Vec<Row>,
    projection: Option<&super::sink::SinkProjection<'_>>,
    tail_clauses: &[Clause],
) {
    if projection.is_some() {
        out.carrier = ClauseCarrier::SinkProjected(std::mem::take(rows));
    } else {
        if let Some(live) = live_from(tail_clauses) {
            trim_rows(graph, rows, &live);
        }
        out.carrier = ClauseCarrier::held(std::mem::take(rows));
    }
}

#[allow(clippy::too_many_arguments)]
fn try_fused_wcoj_arm<'a>(
    ctx: ExecCtx<'a>,
    rows: &[Row],
    clauses: &'a [Clause],
    i: usize,
    slots: &'a ClassSlots<'a>,
    scope: Scope<'_>,
    empty_keyless_agg: EmptyKeylessAgg,
    profile: Option<PlanMetricsSite<'a>>,
) -> Result<Option<MatchArm<'a>>> {
    let [entering] = rows else {
        return Ok(None);
    };
    let ExecCtx { graph, params, .. } = ctx;
    let bound: HashSet<String> = entering.iter().map(|(k, _)| k.clone()).collect();
    let Some((run, plan)) = super::join::wcoj_entry::resolve_fused_wcoj(ctx, clauses, i, &bound)
    else {
        return Ok(None);
    };
    let k = run.clause_count;
    if k < 2 {
        return Ok(None);
    }

    let last_idx = i + k - 1;
    if super::exists_probe::is_boolean_count_span(&clauses[last_idx..], params) {
        return Ok(None);
    }
    let tail_clauses = &clauses[i + k..];
    let fused_clause = MatchClauseInputs {
        optional: false,
        match_mode: relate_ir::MatchMode::DifferentRelationships,
        patterns: &[],
        where_clause: run.where_clauses.first().copied(),
    };
    let tail = open_match_tail(
        ctx,
        clauses,
        last_idx,
        &fused_clause,
        rows,
        slots,
        scope,
        empty_keyless_agg,
        profile,
    )?;

    let mut out = MatchArm {
        carrier: ClauseCarrier::empty(),
        last_result: None,
        skip: k - 1,
        ladder: Some(LadderFacts::walker()),
        streamed: None,
    };
    let landed = run_and_land_tail(graph, tail, tail_clauses, k - 1, &mut out, |run_mode| {
        let (mut cap, reduce) = match run_mode {
            TailRun::Fold(fold) => (
                None,
                Some(MatchReduce {
                    sink: ReduceSink::select(None, Some(fold)),
                    patterns: &[],
                    where_clause: None,
                    params,
                    single_input: true,
                }),
            ),
            TailRun::Direct { cap, projection } => (
                cap,
                projection.map(|proj| MatchReduce {
                    sink: ReduceSink::select(Some(proj), None),
                    patterns: &[],
                    where_clause: None,
                    params,
                    single_input: true,
                }),
            ),
        };
        let mut out_rows = Vec::new();
        let mut charge = graph.retain_bytes(0)?;
        let engaged = super::join::wcoj_entry::try_wcoj_intersect_fused(
            ctx,
            rows,
            &run,
            &plan,
            cap.as_deref_mut(),
            reduce.as_ref(),
            |finished| {
                charge.add_row(graph, finished.values())?;
                out_rows.push(finished);
                Ok(ControlFlow::Continue(()))
            },
        )?;
        Ok(engaged.then_some(out_rows))
    })?;
    if landed.is_none() {
        return Ok(None);
    }

    let (fused_rows, fused_memory_bytes) = match out.streamed {
        Some(StreamedClause { rows, .. }) => (rows, 0),
        None => {
            let landed = out.carrier.probe();
            let row_count = landed.len() as u64;
            out.streamed = Some(StreamedClause {
                rows: Some(row_count),
                downstream: StageDelta::default(),
            });
            let mem = if profile.is_some() {
                rows_logical_bytes(landed)
            } else {
                0
            };
            (Some(row_count), mem)
        }
    };
    if let Some(site) = profile {
        record_fused_clauses(site, i + 1, last_idx, fused_rows, fused_memory_bytes);
    }
    Ok(Some(out))
}

pub(super) fn hash_join_disabled() -> bool {
    #[cfg(test)]
    {
        super::join::HASH_JOIN_DISABLED.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use relate_core::Value;

    use crate::exec::test_support::{exec_autocommit, exec_cypher_on};
    use crate::graph::Graph;
    use crate::overlay::ExecGraph;

    #[test]
    fn match_tail_plan_covers_consumer_direct_projection_and_cap_paths() {
        let graph = Graph::default();
        exec_autocommit(
            &graph,
            "CREATE (:Item {v: 1}), (:Item {v: 2}), (:Item {v: 3})",
        )
        .unwrap();
        let view = ExecGraph::read(&graph);

        let agg = exec_cypher_on(&view, "MATCH (n:Item) RETURN count(n) AS c");
        assert_eq!(agg.rows, vec![vec![Value::Int(3)]]);

        let proj = exec_cypher_on(&view, "MATCH (n:Item) RETURN n.v AS v ORDER BY v");
        assert_eq!(
            proj.rows,
            vec![
                vec![Value::Int(1)],
                vec![Value::Int(2)],
                vec![Value::Int(3)],
            ]
        );

        let capped = exec_cypher_on(&view, "MATCH (n:Item) RETURN n.v AS v LIMIT 2");
        assert_eq!(capped.rows.len(), 2);
    }
}
