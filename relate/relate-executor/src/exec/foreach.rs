//! The FOREACH side-effect boundary — the one home of its policy (the
//! dispatch arm is a one-line delegation, like the DDL arms). The body is
//! a nested clause list the clause engine runs: the dispatcher hands its
//! nested entry in as the `run_body` callback, so this module never
//! reaches back up into the dispatcher.

use relate_core::tokens::WorkspaceCharge;
use relate_core::{Result, Value};
use relate_ir::{Clause, Expr};
use relate_names::SmallName;

use super::mutates_store;
use super::scope::{refresh_rows, ExecScope, Scope};
use super::stream::RowStream;
use crate::ctx::ExecCtx;
use crate::eval::{eval, iterated, retain_value_vec};
use crate::metrics::ParkedRecord;
use crate::row::Row;

/// One FOREACH clause's parts, borrowed from the IR clause.
#[derive(Clone, Copy)]
pub(crate) struct ForeachSpec<'c> {
    pub(crate) variable: &'c SmallName,
    pub(crate) list: &'c Expr,
    pub(crate) clauses: &'c [Clause],
}

/// The FOREACH clause's input policy — the one owner of the list-isolation
/// decision. A list that sees what the body writes ([`list_sees_body_writes`])
/// is evaluated for every input row before any body write runs — Neo4j's
/// `Eager` between the list and the `Foreach` — so the whole input is held
/// (the declared breaker, charged on the workspace ledger) and the lists
/// are evaluated in one pass ahead of the bodies, their container billed
/// on both meters (ADR-0463). Every other form is ADR-0660's `pass`
/// disposition: one bounded batch written at a time through the barrier,
/// each row's list evaluated just before its own bodies, never retained.
///
/// The body runs under the enclosing scope with the loop variable's
/// shadowing dropped (`without_shadowed`): an importing or VALUE binding
/// the body names stays visible; the loop variable's own spelling is the
/// body's. `run_body` runs the body's clause list once over one seed row
/// under that scope — the dispatcher's nested clause-engine entry.
pub(super) fn foreach_from_stream<'a, 'b>(
    ctx: ExecCtx<'b>,
    mut stream: RowStream<'a>,
    spec: ForeachSpec<'b>,
    outer_scope: Scope<'_>,
    record: Option<ParkedRecord<'a>>,
    run_body: impl Fn(Row, Scope<'_>) -> Result<()> + Copy + 'b,
) -> Result<RowStream<'b>>
where
    'a: 'b,
{
    let inner_scope = outer_scope
        .to_owned_scope()
        .map(|s| s.without_shadowed(spec.variable));
    if list_sees_body_writes(spec.list, spec.clauses) {
        let mut rows = stream.drain()?;
        let _held = crate::workspace::charge_row_buffer(&rows)?;
        let lists = retain_value_vec(
            ctx.graph,
            rows.len(),
            rows.iter().map(|row| eval_list(ctx, row, spec.list)),
        )?;
        // The lists' ledger charge, held beside `_held` until the last body
        // has run, as the lists are.
        let _lists_held =
            WorkspaceCharge::retain_with(|| crate::workspace::value_vec_heap(&lists))?;
        run_rows(
            &rows,
            lists.into_iter().map(Ok),
            spec.variable,
            inner_scope.as_ref(),
            run_body,
        )?;
        // The held rows are past every body write: a bound entity the
        // bodies updated is re-read, the write arms' own refresh.
        refresh_rows(ctx.graph, &mut rows);
        Ok(RowStream::held_profiled(rows, record))
    } else {
        Ok(stream.write_barrier(
            move |rows| {
                let lists = rows.iter().map(|row| eval_list(ctx, row, spec.list));
                run_rows(&rows, lists, spec.variable, inner_scope.as_ref(), run_body)?;
                Ok(rows)
            },
            record,
        ))
    }
}

/// Whether a FOREACH `list` sees what its own `body` writes — the
/// clause-internal form of the eager boundary's question. A list that
/// reads the store (a pattern comprehension, a subquery: an
/// [`Expr::reads_graph`] node anywhere in it) observes every label, type
/// and key, so any body write can change it, and a later row's list would
/// see an earlier row's writes. A list that reads only its own row's bound
/// entities (a property, a label) reads them row by row, the way `SET`'s
/// own expressions do, so it never needs isolating. A nested FOREACH's
/// writes are the body's (`mutates_store` answers for the clause); its own
/// list is its own clause's question when the nested clause runs.
pub(super) fn list_sees_body_writes(list: &Expr, body: &[Clause]) -> bool {
    list.any(&mut |expr: &Expr| expr.reads_graph()) && body.iter().any(mutates_store)
}

/// One row's list value — the one per-row evaluation both input policies
/// share, so each samples cancellation alike before it evaluates.
fn eval_list(ctx: ExecCtx<'_>, row: &Row, list: &Expr) -> Result<Value> {
    ctx.graph.check_cancelled()?;
    eval(ctx.graph, row, list, ctx.params)
}

/// Every row's body passes, row by row, each over the list `lists`
/// yields for it — the one per-row walk both input policies share: the
/// isolated lists already evaluated, or each evaluated lazily just before
/// its own row's bodies. One body pass per item of the list: the body is
/// side effects, and its produced rows are discarded (`run_body` answers
/// none) — a void CALL's rows and a conditional's merge are consumed by
/// the boundary by design.
///
/// The RETURN-inside-FOREACH composition is the *front end's* rule
/// (`validate_foreach_body`, the statically decidable home): the parser
/// admits the clause list, validation rejects the composition before
/// lowering, and this boundary does not re-scan the body. A caller that
/// bypasses validation therefore gets the body's RETURN executed and its
/// rows silently discarded — ownership, not a fail-closed backstop.
///
/// ADR-0395: each item's clause list is one nested clause-engine pass per
/// row, so a wide list compounds on the statement's budget like any other
/// nesting. FOREACH clauses are not the statement's operators: the nested
/// boundary is the explicit `None` site — no PROFILE facts cross it, and
/// no produced rows or statement result crosses it either.
fn run_rows(
    rows: &[Row],
    lists: impl Iterator<Item = Result<Value>>,
    variable: &SmallName,
    inner_scope: Option<&ExecScope>,
    run_body: impl Fn(Row, Scope<'_>) -> Result<()>,
) -> Result<()> {
    let body_scope = Scope::from(inner_scope);
    for (row, list) in rows.iter().zip(lists) {
        for value in iterated(list?) {
            let mut seed = row.clone();
            variable.with_str(|name| seed.insert_name(name, value));
            run_body(seed, body_scope)?;
        }
    }
    Ok(())
}
