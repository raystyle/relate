//! Conditional (`WHEN … THEN … ELSE …`) batch evaluator (ADR-0883): evaluates
//! each driving row's taken branch in input row order without per-branch
//! buckets or result-row cloning. Read-only conditionals stream through
//! `RowStream::map_batches`; writing conditionals drain their input first and
//! evaluate through this same function.

use std::collections::BTreeMap;

use relate_core::{Result, Value};
use relate_ir::Query;

use crate::ctx::QueryCtx;

use super::super::seeded_body::{
    execute_query_seeded_in_scope, ArmColumns, BodyEntry, BodyScope, CallImports,
};
use super::project_row;
use crate::eval::{bool_or_null, eval};
use crate::exec::conditional_branches::ConditionalBranches;
use crate::exec::row_production::body_projects_rows;
use crate::exec::scope::{refresh_rows, Scope};
use crate::exec::QueryResult;
use crate::overlay::ExecGraph;
use crate::row::Row;

/// Run the conditional over one batch of driving rows and emit surviving rows
/// in input row order, then branch output order (ADR-0883). Used when the
/// conditional is read-only and either single-branch or followed by an
/// order-insensitive consumer.
pub(in crate::exec) fn eval_conditional_into(
    graph: &ExecGraph<'_>,
    rows: Vec<Row>,
    branches: &ConditionalBranches<'_>,
    params: &BTreeMap<String, Value>,
    qctx: QueryCtx<'_>,
    outer_scope: Scope<'_>,
    out: &mut Vec<Row>,
) -> Result<()> {
    let mut retained = graph.retain_bytes(0)?;
    for mut row in rows {
        graph.check_cancelled()?;
        refresh_rows(graph, std::slice::from_mut(&mut row));
        let Some((_, query)) = taken_branch(graph, &row, branches, params)? else {
            continue;
        };
        let branch_values = outer_scope.values().map(|scope| scope.lifted_from(&row));
        let result = execute_query_seeded_in_scope(
            graph,
            query,
            params,
            vec![row.clone()],
            qctx,
            BodyEntry {
                scope: BodyScope::RowScope(&row),
                imports: CallImports::Naked,
                values: branch_values.as_ref(),
                arms: ArmColumns::DeclaredOnly(&row),
                empty_keyless_agg: super::super::aggregate::EmptyKeylessAgg::Identity,
            },
        )?;
        // A body that projects no statement result (a write-only / `FINISH`
        // / DDL body) contributes no rows: its surviving seed row is a
        // pass-through, never a result. The branch still ran, so its writes
        // stand.
        if body_projects_rows(query) {
            retained.add_rows(graph, result.rows.len(), result.columns.len())?;
            append_query_rows(out, result);
        }
    }
    Ok(())
}

/// Run the conditional over drained rows and emit surviving rows grouped by
/// branch in written order (`WHEN` #1, `WHEN` #2, …, `ELSE`), charging every
/// produced row against the expression memory limit (ADR-0463). Used for
/// writing conditionals and multi-branch order-sensitive shapes.
pub(in crate::exec) fn eval_conditional_grouped_into(
    graph: &ExecGraph<'_>,
    rows: Vec<Row>,
    branches: &ConditionalBranches<'_>,
    params: &BTreeMap<String, Value>,
    qctx: QueryCtx<'_>,
    outer_scope: Scope<'_>,
    out: &mut Vec<Row>,
) -> Result<()> {
    let mut buckets: Vec<Vec<Row>> = vec![Vec::new(); branches.bucket_count()];
    let mut retained = graph.retain_bytes(0)?;
    for mut row in rows {
        graph.check_cancelled()?;
        refresh_rows(graph, std::slice::from_mut(&mut row));
        let Some((index, query)) = taken_branch(graph, &row, branches, params)? else {
            continue;
        };
        let branch_values = outer_scope.values().map(|scope| scope.lifted_from(&row));
        let result = execute_query_seeded_in_scope(
            graph,
            query,
            params,
            vec![row.clone()],
            qctx,
            BodyEntry {
                scope: BodyScope::RowScope(&row),
                imports: CallImports::Naked,
                values: branch_values.as_ref(),
                arms: ArmColumns::DeclaredOnly(&row),
                empty_keyless_agg: super::super::aggregate::EmptyKeylessAgg::Identity,
            },
        )?;
        if body_projects_rows(query) {
            retained.add_rows(graph, result.rows.len(), result.columns.len())?;
            append_query_rows(&mut buckets[index], result);
        }
    }
    for bucket in buckets {
        out.extend(bucket);
    }
    Ok(())
}

/// The row's one taken branch, in source order — its bucket index and query.
/// `None` when no predicate holds and there is no `ELSE`: nothing runs for
/// the row.
fn taken_branch<'q>(
    graph: &ExecGraph<'_>,
    row: &Row,
    branches: &ConditionalBranches<'q>,
    params: &BTreeMap<String, Value>,
) -> Result<Option<(usize, &'q Query)>> {
    let (raw_branches, else_query) = branches.raw();
    for (index, (predicate, query)) in raw_branches.iter().enumerate() {
        let value = eval(graph, row, predicate, params)?;
        // A `WHEN` predicate is a boolean: `eval::bool_or_null` leaves the
        // branch untaken on null/false and rejects any other non-boolean
        // value (Neo4j 22G03), never truthy-coercing it.
        if let Some(true) = bool_or_null(&value, "WHEN predicate")? {
            return Ok(Some((index, query)));
        }
    }
    Ok(else_query.map(|query| (branches.else_index(), query)))
}

fn append_query_rows(out: &mut Vec<Row>, result: QueryResult) {
    for values in result.rows {
        out.push(project_row(&result.columns, &values).collect());
    }
}
