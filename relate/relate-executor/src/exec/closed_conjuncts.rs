//! A closed `WHERE` conjunct that must fail fails the statement when its
//! filter starts (ADR-0895).
//!
//! The reference engine judges the closed conjuncts of a `WHERE`
//! predicate — no variable, no aggregate, nothing row-unstable — before it
//! reads a row, so `WHERE 1 <= 1999 / 0` raises even over an input that has
//! none. The executor asks the same question here with the evaluator that
//! judges the conjunct per row: the error class, text and status pair are
//! the ones the statement already raises with a row, and a conjunct that
//! evaluates to `false` or `null` changes nothing.
//!
//! The unit is the top-level conjunct ([`and_conjuncts`], the one split
//! policy, which keeps an `AND` with an absorbing `false` operand whole so
//! a dead operand never runs). `OR`, `CASE` and `coalesce` stay inside one
//! conjunct and evaluate with the engine's short-circuiting evaluator, so
//! only the taken branch is judged.
//!
//! When a clause's filter starts is decided once, by [`filter_starting`]: the
//! part-entry check and the `MATCH` arm both read it, so the two halves
//! cannot drift.

use std::borrow::Cow;

use relate_core::{Result, Value};
use relate_ir::{is_agg_expr, Clause, Expr};

use crate::ctx::ExecCtx;
use crate::eval::eval_row_invariant;
use crate::exec::pushdown::and_conjuncts;

/// When a clause's `WHERE` filter starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FilterStart {
    /// Whether or not an earlier clause produced a row: a plain `MATCH`, a
    /// `WITH … WHERE`, and an `OPTIONAL MATCH` that opens its part (which a
    /// subquery body enters once per outer row).
    AtPartEntry,
    /// When an outer row enters it: an `OPTIONAL MATCH` that follows other
    /// clauses.
    OnOuterRow,
}

/// The `WHERE` slot of a clause that owns one, read-only or mutable: the one
/// statement of which clause kinds carry a filter, so the start decision
/// and the dead-filter rewrite cannot disagree about it.
macro_rules! where_slot_fn {
    ($name:ident, $($mutability:tt)?) => {
        fn $name(clause: &$($mutability)? Clause) -> Option<&$($mutability)? Option<Expr>> {
            match clause {
                Clause::Match { where_clause, .. } | Clause::With { where_clause, .. } => {
                    Some(where_clause)
                }
                _ => None,
            }
        }
    };
}
where_slot_fn!(where_slot,);
where_slot_fn!(where_slot_mut, mut);

/// The `WHERE` predicate `clause` (at index `i` of its part) owns when its
/// filter starts at `wanted`; `None` for a clause without one, or whose
/// filter starts at the other point. The one place the start is decided:
/// both callers ask it for their own half.
fn filter_starting(clause: &Clause, i: usize, wanted: FilterStart) -> Option<&Expr> {
    let where_expr = where_slot(clause)?.as_ref()?;
    let start = match clause {
        Clause::Match { optional: true, .. } if i > 0 => FilterStart::OnOuterRow,
        _ => FilterStart::AtPartEntry,
    };
    (start == wanted).then_some(where_expr)
}

/// Judge the closed conjuncts of every filter in `clauses` that starts at
/// part entry, in clause order, and return the first error. The clauses to
/// run are the ones given, or, when a filter holds a closed conjunct that
/// evaluates to `false` beside others, a copy in which that filter is
/// `WHERE false`.
pub(in crate::exec) fn check_part_closed_conjuncts<'a>(
    ctx: ExecCtx<'_>,
    clauses: &'a [Clause],
) -> Result<Cow<'a, [Clause]>> {
    let mut decided = Cow::Borrowed(clauses);
    for (i, clause) in clauses.iter().enumerate() {
        let Some(where_expr) = filter_starting(clause, i, FilterStart::AtPartEntry) else {
            continue;
        };
        if judge_closed_conjuncts(ctx, where_expr)? == Verdict::Dead {
            *where_slot_mut(&mut decided.to_mut()[i])
                .expect("`filter_starting` admitted this clause through its WHERE slot") =
                Some(Expr::Bool(false));
        }
    }
    Ok(decided)
}

/// Judge the closed conjuncts of `clause` when an outer row enters it —
/// the filters [`check_part_closed_conjuncts`] leaves to the clause's own
/// arm. A clause whose filter starts at part entry judges nothing here.
/// The clause is read in place by every consumer behind it, so a dead
/// filter is not rewritten here: only the errors are judged.
pub(in crate::exec) fn check_entering_row_closed_conjuncts(
    ctx: ExecCtx<'_>,
    clause: &Clause,
    i: usize,
) -> Result<()> {
    filter_starting(clause, i, FilterStart::OnOuterRow)
        .map_or(Ok(()), |where_expr| judge_entering_filter(ctx, where_expr))
}

/// Judge the closed conjuncts of a `WHERE` that starts when an outer row
/// enters it: the form a fused chain stage calls with the filter it holds,
/// which the clause form above shares.
pub(in crate::exec) fn judge_entering_filter(ctx: ExecCtx<'_>, where_expr: &Expr) -> Result<()> {
    judge_closed_conjuncts(ctx, where_expr).map(drop)
}

/// What the closed conjuncts of one `WHERE` say about the filter.
#[derive(PartialEq, Eq)]
enum Verdict {
    /// No closed conjunct decides: the filter runs as written.
    Open,
    /// A closed conjunct evaluates to `false` beside other conjuncts: the
    /// filter keeps no row, and no row may evaluate the others (a row
    /// reaching `1/0 > 0 AND 1 > 2` must answer, not raise, as the
    /// reference engine does).
    Dead,
}

/// The verdict of the closed conjuncts of `where_expr`, or the error of
/// the first closed conjunct that fails to evaluate. A constant `false`
/// decides the conjunction before its other sides are judged — whether it
/// is written (`false AND x`) or derived (`NOT true AND x`, `1 > 2 AND x`)
/// — so an error a dead operand would raise is never the statement's, as
/// the reference engine answers in either operand order. `null` decides
/// nothing. Every error a closed conjunct raises is the statement's,
/// the wrong-type argument errors included: the reference raises them
/// when the filter starts too.
fn judge_closed_conjuncts(ctx: ExecCtx<'_>, where_expr: &Expr) -> Result<Verdict> {
    let mut conjuncts = Vec::new();
    and_conjuncts(where_expr, &mut conjuncts);
    let mut first_error = None;
    for conjunct in &conjuncts {
        // A `WITH … WHERE` over an aggregation reads the group's
        // aggregate, which no evaluation outside the aggregation has.
        if is_agg_expr(conjunct) {
            continue;
        }
        match eval_row_invariant(conjunct, ctx.graph, ctx.params) {
            Ok(Some(Value::Bool(false))) => {
                return Ok(if conjuncts.len() > 1 {
                    Verdict::Dead
                } else {
                    Verdict::Open
                });
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
            Ok(_) => {}
        }
    }
    first_error.map_or(Ok(Verdict::Open), Err)
}
