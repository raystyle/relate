//! The dispatcher's read path (ADR-0682): the streamable-part admission
//! and the seeded and streamed part entries that run one part's clauses
//! read-only.

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::{Clause, ValueClause};
use relate_planner::LogicalPlan;

use crate::consumer::StreamSink;
use crate::ctx::{PartStrategies, QueryCtx};
use crate::graph::QueryStats;
use crate::metrics::PlanMetricsSite;
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::super::call::concluding_part_result;
use super::super::classification::ProjectionFields;
use super::super::project::maps_each_row;
use super::super::scope::{ExecScope, Scope};
use super::super::QueryResult;
use super::{run_clauses_mode, ClauseMode, Terminal};

/// The one part of a plan whose answer streams from its terminal `RETURN`
/// to a batch consumer (ADR-0682 decision 1): the part's clause list with
/// its VALUE definitions and strategies. Only [`streamable_part`]
/// constructs it, so holding one is the proof of the shape.
#[derive(Clone, Copy)]
pub(crate) struct StreamablePart<'p> {
    clauses: &'p [Clause],
    value_defs: &'p [ValueClause],
    part_value_defs: &'p [ValueClause],
    strategies: PartStrategies<'p>,
}

/// The plan's streamable part, when its shape streams (ADR-0682 decision
/// 1): a single stage (no `NEXT`) with a single part (no `UNION`), no
/// `USE` clause, ending in a `RETURN` whose projection maps each row — no
/// aggregation, `DISTINCT`, `ORDER BY`, `SKIP` or `LIMIT`, so each pulled
/// batch projects independently of every other. `None` keeps the
/// materialized terminal; its result replays through the same consumer
/// after the run.
pub(crate) fn streamable_part(plan: &LogicalPlan) -> Result<Option<StreamablePart<'_>>> {
    let [part] = plan.parts.as_slice() else {
        return Ok(None);
    };
    if plan.next.is_some() {
        return Ok(None);
    }
    let clauses = part.clauses.as_slice();
    if clauses
        .iter()
        .any(|clause| matches!(clause, Clause::Use { .. }))
    {
        return Ok(None);
    }
    let Some(clause @ Clause::Return { .. }) = clauses.last() else {
        return Ok(None);
    };
    let streams = maps_each_row(&ProjectionFields::of_projection(clause)?);
    Ok(streams.then_some(StreamablePart {
        clauses,
        value_defs: &plan.value_defs,
        part_value_defs: &part.value_defs,
        strategies: PartStrategies::for_part(plan, 0),
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_part_read_seeded(
    graph: &ExecGraph<'_>,
    clauses: &[Clause],
    params: &BTreeMap<String, Value>,
    rows: Vec<Row>,
    qctx: QueryCtx<'_>,
    profile: Option<PlanMetricsSite<'_>>,
    scope: Option<&ExecScope>,
    strategies: Option<PartStrategies<'_>>,
) -> Result<QueryResult> {
    read_part(
        graph,
        clauses,
        params,
        rows,
        qctx,
        profile,
        scope,
        Terminal::Land,
        strategies,
    )
}

/// [`execute_part_read_seeded`] for the admitted streamable part (ADR-0682):
/// the terminal `RETURN` hands its batches to `sink`. No PROFILE site — a
/// PROFILE run keeps the materialized terminal — and no enclosing scope:
/// the only scope this route can carry is the one its own VALUE
/// definitions build here, evaluated over the seed and attached before
/// the run. It takes the statement's seed rows like its seeded twin: only
/// the statement entry hands rows down, never a token.
///
/// This route never reaches the seeded entries' walk, yet its rows are
/// produced while `read_part` runs (the consumer is fed inline by the
/// terminal), so the probe armed around the dispatch reads a complete grade
/// when the entry returns.
///
/// The scope derivation is the stage walk's own stage→part ladder, the
/// two scope-owned seams ([`ExecScope::enter_defs_over_seed`] and
/// [`ExecScope::under`], homed in the scope module): the stage's
/// definitions over the entry's seed row, then the part's
/// brace-isolated definitions over the resulting scope's bindings —
/// never a hand-rolled pair of ladder calls that could drift from it.
pub(crate) fn execute_part_read_streamed(
    graph: &ExecGraph<'_>,
    part: StreamablePart<'_>,
    params: &BTreeMap<String, Value>,
    mut rows: Vec<Row>,
    qctx: QueryCtx<'_>,
    sink: &mut StreamSink<'_>,
) -> Result<QueryResult> {
    // The stage's definitions evaluate over the entry's seed row, the
    // part's over the resulting scope's bindings — the stage walk's own
    // ladder, and the seed-clone guard lives inside the seam, once.
    let mut scope = ExecScope::default();
    scope.enter_defs_over_seed(graph, part.value_defs, params, &mut rows)?;
    let scope = ExecScope::under(
        graph,
        &scope,
        crate::ctx::empty_row(),
        part.part_value_defs,
        params,
        &mut rows,
    )?;
    read_part(
        graph,
        part.clauses,
        params,
        rows,
        qctx,
        None,
        Some(&scope),
        Terminal::Stream(sink),
        Some(part.strategies),
    )
}

#[allow(clippy::too_many_arguments)]
fn read_part(
    graph: &ExecGraph<'_>,
    clauses: &[Clause],
    params: &BTreeMap<String, Value>,
    rows: Vec<Row>,
    qctx: QueryCtx<'_>,
    profile: Option<PlanMetricsSite<'_>>,
    scope: Option<&ExecScope>,
    terminal: Terminal<'_, '_>,
    strategies: Option<PartStrategies<'_>>,
) -> Result<QueryResult> {
    let (mut rows, last_result) = run_clauses_mode(
        graph,
        ClauseMode::Read,
        clauses,
        params,
        rows,
        qctx,
        profile,
        Scope::from(scope),
        super::super::aggregate::EmptyKeylessAgg::Identity,
        terminal,
        strategies,
    )?;
    // The read path reports no write stats; its wrapper resets stats on
    // the way out regardless.
    concluding_part_result(
        graph,
        clauses,
        &mut rows,
        last_result,
        scope,
        QueryStats::default(),
    )
}
