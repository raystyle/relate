use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::Clause;
use relate_planner::{LogicalPlan, PlanPart};

use crate::ctx::PartStrategies;
use crate::metrics::{PlanMetricsSink, PlanMetricsSite};
use crate::overlay::ExecGraph;
use crate::row::Row;

use super::scope::ExecScope;
use super::{result_seed_rows, row_production, union, QueryResult};

/// The per-part runner both statement entries supply — the write path's
/// clause loop with its concluding result, the read path's read part —
/// named once as the type the entry's parameter and [`StageWalk`]'s
/// field carry, so the five-argument contract is spelled one place,
/// never twice. The clause list, the scope and their borrows are the
/// runner's own per-call facts (higher-ranked, any borrow a part hands
/// it); `'a` carries the statement's facts the site and strategy view
/// borrow.
type PartRun<'a> = dyn Fn(
        &[Clause],
        Vec<Row>,
        Option<&ExecScope>,
        Option<PlanMetricsSite<'a>>,
        PartStrategies<'a>,
    ) -> Result<QueryResult>
    + 'a;

/// One statement's stage walk — the one spelling both statement entries
/// run after their prelude (ADR-0344 phase 2 review): the walk starts at
/// the plan's root stage over the entry's seeds, folds each stage's parts
/// through the entry's per-part runner, and recurses into the NEXT stage with
/// the shared seeding policy (ADR-0287) and the stage count (the tree's stage
/// numbering: the root is stage 1, every NEXT link one later). Each part's
/// PROFILE site is derived here, where the `(stage, part)` key is known — the
/// sink the admission attached and the part's own numbers, one fact — and
/// the statement's constructor-memo facts are reported once the walk
/// finished. The entries supply only the per-part runner: the write path's
/// clause loop with its concluding result, the read path's read part. The
/// stage's VALUE definitions are evaluated into the scope each part runs
/// under — a UNION arm's own stay brace-isolated in that part's scope —
/// and the scope's surviving bindings ride the NEXT stage's seeds
/// (`for_next_stage`).
pub(super) fn walk_statement<'a>(
    graph: &'a ExecGraph<'_>,
    plan: &'a LogicalPlan,
    params: &'a BTreeMap<String, Value>,
    seeds: Vec<Row>,
    sink: Option<&'a dyn PlanMetricsSink>,
    run_part: &'a PartRun<'a>,
) -> Result<QueryResult> {
    let walk = StageWalk {
        graph,
        plan,
        params,
        sink,
        run_part,
    };
    let result = walk.run(1, seeds, ExecScope::default())?;
    report_statement_memos(graph, sink);
    Ok(result)
}

/// The walk's carried facts as one value: the graph view, the
/// parameters, the PROFILE sink and the entry's per-part runner are
/// invariant across the whole recursion, and the level's own plan rides
/// the same value so a NEXT stage renews it in the one place it changes
/// — each recursion level takes only what varies (the stage number, the
/// seeds, the scope), never the invariant facts positionally.
struct StageWalk<'a> {
    graph: &'a ExecGraph<'a>,
    plan: &'a LogicalPlan,
    params: &'a BTreeMap<String, Value>,
    sink: Option<&'a dyn PlanMetricsSink>,
    run_part: &'a PartRun<'a>,
}

impl StageWalk<'_> {
    fn run(&self, stage: usize, seeds: Vec<Row>, stage_scope: ExecScope) -> Result<QueryResult> {
        // The stage's and each part's VALUE-definition preludes are the
        // one seam ([`ExecScope::under`], homed on the scope): the
        // stage's definitions over the carried scope, the part's
        // brace-isolated ones over the stage's scope — differing only in
        // which scope, defs and seed list each passes.
        let mut seeds = seeds;
        let stage_scope = ExecScope::under(
            self.graph,
            &stage_scope,
            crate::ctx::empty_row(),
            &self.plan.value_defs,
            self.params,
            &mut seeds,
        )?;
        let site = |part: usize| self.sink.map(|sink| PlanMetricsSite::at(sink, stage, part));
        let run_one = |part: &PlanPart, part_idx: usize, mut part_seeds: Vec<Row>| {
            let part_scope = ExecScope::under(
                self.graph,
                &stage_scope,
                crate::ctx::empty_row(),
                &part.value_defs,
                self.params,
                &mut part_seeds,
            )?;
            (self.run_part)(
                &part.clauses,
                part_seeds,
                Some(&part_scope),
                site(part_idx),
                PartStrategies::for_part(self.plan, part_idx),
            )
        };
        // Every stage folds through the one UNION fold: a lone part is
        // the fold's degenerate case (`union_mode(&[])` is `All`, and
        // one part aligns against nothing), so there is no lone-part arm
        // to drift from it. The last part takes the seeds whole; earlier
        // parts copy them — the same per-part seeding the subquery
        // walker's fold uses, decided by the fold's iterator (the owner
        // of the order), never re-derived by index inside it.
        let result = union::fold_parts(self.plan, |part_idx, part, is_last| {
            let part_seeds = if is_last {
                std::mem::take(&mut seeds)
            } else {
                seeds.clone()
            };
            run_one(part, part_idx, part_seeds)
        })?;
        match &self.plan.next {
            Some(next) => {
                let mut next_rows = next_seeds(
                    &result,
                    self.plan.parts.iter().map(|p| p.clauses.as_slice()),
                );
                let next_scope = stage_scope.for_next_stage(&result.columns);
                next_scope.carry_into(&mut next_rows);
                StageWalk {
                    plan: next,
                    ..*self
                }
                .run(stage + 1, next_rows, next_scope)
            }
            None => Ok(result),
        }
    }
}

/// Hand the statement's constructor-memo facts (ADR-0654 §3) to the
/// PROFILE sink once the statement finished: they serve any expression, so
/// they belong to the statement, not to an operator. A non-PROFILE
/// statement has no sink and reads nothing.
fn report_statement_memos(graph: &ExecGraph<'_>, sink: Option<&dyn PlanMetricsSink>) {
    if let Some(sink) = sink {
        sink.record_statement_memos(graph.construct_memo_record());
    }
}

/// The NEXT-stage seeding policy (one spelling, every NEXT-chain walker
/// reads it — both pass their parts iterator, plan-level or subquery):
/// the stage's result rows, or — for a stage whose unit output is a
/// single row (ADR-0287) — one empty seed so the next stage still runs.
pub(crate) fn next_seeds<'p>(
    result: &QueryResult,
    parts: impl Iterator<Item = &'p [Clause]>,
) -> Vec<Row> {
    let mut seeds = result_seed_rows(result);
    if seeds.is_empty() && row_production::parts_have_unit_output(parts) {
        seeds.push(Row::new());
    }
    seeds
}
