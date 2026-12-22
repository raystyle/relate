//! The `CALL { … } IN TRANSACTIONS` rules: the modifier battery (the
//! per-modifier scope and shape rules — batch size and concurrency
//! arguments, the retry duration, `REPORT STATUS`) and the composition
//! family (where a batched call may sit at all — the VALUE boundary and
//! the nested-call rule, over one traversal with the depth explicit).
//! Split from `subquery.rs` so each file owns one concern.

use relate_core::{Error, Result};
use relate_ir::{Clause, InTransactions, Query, SingleQuery};

use crate::expr_check::{check_expr, expr_non_static};
use crate::literal::{check_modifier_literal, ModifierSite};

use super::write::ClausePosition;
use super::Scope;

const VALUE_WITH_IN_TRANSACTIONS: &str =
    "InvalidClauseComposition: VALUE cannot be combined with CALL IN TRANSACTIONS";

/// Where an `IN TRANSACTIONS` composition rule counts a batched call —
/// the one distinction both rules read, stated once: whether a nested
/// `CALL { … }` body's clauses count.
///
/// - [`Depth::Direct`] — the statement block's own clause tree: every
///   stage and part, plus the `WHEN`/`ELSE` arm bodies and `FOREACH`
///   bodies that are the same block's clauses. A nested `CALL { … }`
///   body's clauses are that call's own, never this block's.
/// - [`Depth::Nested`] — any nested `CALL { … }` body and its `FOREACH`
///   bodies; `WHEN`/`ELSE` arms inside a plain `CALL` body are permitted
///   to run `CALL IN TRANSACTIONS` (pinned by `exec::conditional_tests`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Depth {
    Direct,
    Nested,
}

/// Whether a `CALL { … } IN TRANSACTIONS` sits in `query` at `depth`:
/// the stage/part recursion rides [`crate::query_any_clause`] (the one
/// part-vs-`NEXT` spelling), never a hand-rolled stage loop.
pub(super) fn contains_in_transactions(query: &Query, depth: Depth) -> bool {
    crate::query_any_clause(query, &mut |clause| {
        clause_in_transactions_at(clause, depth)
    })
}

/// The per-clause half of [`contains_in_transactions`]: one top-level
/// clause of a part, judged at `depth`.
fn clause_in_transactions_at(clause: &Clause, depth: Depth) -> bool {
    match clause {
        Clause::CallSubquery { query: body, .. } => {
            crate::clause_kind::clause_is_in_transactions(clause)
                || (depth == Depth::Nested && contains_in_transactions(body, depth))
        }
        Clause::Conditional {
            branches,
            else_query,
        } => {
            depth == Depth::Direct
                && relate_ir::conditional_arm_queries(branches, else_query.as_deref())
                    .any(|body| contains_in_transactions(body, depth))
        }
        Clause::Foreach { clauses, .. } => clauses
            .iter()
            .any(|clause| clause_in_transactions_at(clause, depth)),
        _ => false,
    }
}

/// The VALUE boundary's direct-batched-call fact, stated once over a
/// clause slice: a `CALL { … } IN TRANSACTIONS` sitting directly in
/// `clauses` — the `Depth` table's `Direct` row (the `WHEN`/`ELSE` arm
/// and `FOREACH` bodies that are the same block's clauses included; a
/// nested `CALL { … }` body's own batched calls are that body's
/// level's, never this one's). The part's own reject helper reads it
/// over its own clause list.
fn direct_batched_call(clauses: &[Clause]) -> bool {
    clauses
        .iter()
        .any(|clause| clause_in_transactions_at(clause, Depth::Direct))
}

/// The VALUE boundary rule (one half): a statement block whose stage
/// carries VALUE definitions admits no `CALL { … } IN TRANSACTIONS`
/// directly — inside such a call's inner body is fine (the `Depth`
/// table's `Direct` row). Rides [`contains_in_transactions`], the one
/// walk-and-accumulate spelling, so the rule never hand-rolls its own
/// found fold.
pub(crate) fn reject_direct_in_transactions(query: &Query) -> Result<()> {
    if contains_in_transactions(query, Depth::Direct) {
        return Err(Error::syntax(VALUE_WITH_IN_TRANSACTIONS));
    }
    Ok(())
}

/// The VALUE boundary rule's part half: one `UNION` arm's own clause
/// list, judged exactly as [`reject_direct_in_transactions`] judges the
/// stage's.
pub(crate) fn reject_part_direct_in_transactions(part: &SingleQuery) -> Result<()> {
    if direct_batched_call(&part.clauses) {
        return Err(Error::syntax(VALUE_WITH_IN_TRANSACTIONS));
    }
    Ok(())
}

/// Validate one `IN TRANSACTIONS` modifier list. The `REPORT STATUS`
/// variable's binding is the caller's: it joins the CALL body's export set
/// in one post-CALL name-space check, so no half of the name space is
/// inserted (or collision-checked) before the other. The clause's
/// [`ClausePosition`] is the one position value the battery reads (the
/// `REPORT STATUS` terminality check's part and index).
pub(super) fn check_in_transactions_modifiers(
    tx: &InTransactions,
    scope: &Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    position: ClausePosition<'_>,
) -> Result<()> {
    for expr in tx.exprs() {
        check_expr(scope.expr_ctx(), is_write_procedure, expr)?;
    }
    if let Some(n) = &tx.batch_size {
        check_modifier_literal(n, &ModifierSite::BATCH_SIZE)?;
    }
    if let relate_ir::Concurrency::Value(n) = &tx.concurrency {
        check_modifier_literal(n, &ModifierSite::CONCURRENCY)?;
        if expr_non_static(n) {
            return Err(Error::syntax(
                "NonStaticConcurrency: concurrency cannot reference row variables",
            ));
        }
    }
    if let relate_ir::OnError::Retry {
        duration: Some(duration),
        ..
    } = &tx.on_error
    {
        if expr_non_static(duration) {
            return Err(Error::syntax(
                "InvalidArgumentExpression: retry duration must be static",
            ));
        }
        check_modifier_literal(duration, &ModifierSite::RETRY_DURATION)?;
    }
    if tx.report_status.is_some() {
        // A failing batch aborts before any status row can be produced:
        // `ON ERROR FAIL` (the default when ON ERROR is absent) and
        // `RETRY … THEN FAIL` both project onto the same outcome.
        if tx.on_error.outcome() == relate_ir::RetryFallback::Fail {
            return Err(Error::syntax(
                "InvalidReportStatusUsage: REPORT STATUS requires ON ERROR CONTINUE, \
                 BREAK, or RETRY with THEN CONTINUE or THEN BREAK",
            ));
        }
        if position.is_terminal() {
            return Err(Error::syntax(
                "InvalidClauseComposition: REPORT STATUS cannot terminate a query",
            ));
        }
    }
    Ok(())
}
