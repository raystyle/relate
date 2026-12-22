//! The per-clause walk and classification family: the single-clause traversal
//! ([`walk_clause`] and its projection/search/`SET`/`REMOVE` helpers), the
//! direct pattern-slot enumerator ([`try_for_each_pattern_expr`]), and the
//! per-clause classification helpers (`clause_patterns`, `clause_read_vars`,
//! `call_scope_imports`, `call_import_vars`). Split from `walk_query.rs` (the
//! LABS-311 size gate) so the whole per-clause family lives together while
//! `super` keeps the visitor seam and query/expression walks.

use std::collections::HashSet;
use std::convert::Infallible;
use std::ops::ControlFlow;

use relate_core::Result;
use relate_names::SmallName;

use super::{
    pattern_anchor_variables, walk_expr, walk_label_expr, walk_pattern, ClausePhase, ClauseVisitor,
    WalkDescent,
};
use crate::ast::ProjectionSlots;
use crate::search::SearchStep;
use crate::walk::{control_to_result, result_to_control};
use crate::{try_conditional_arm_bodies, Clause, Expr, ExprRole, PathPattern, RemoveItem, SetItem};

/// The explicit import list of an isolated `CALL (vars) { … }` /
/// `CALL () { … }` clause (`Some(vars)`), or `None` for any other clause
/// (including `CALL (*) { … }` and naked `CALL { … }`, whose bodies reach
/// the enclosing row directly). The one clause-level projection over
/// [`crate::CallScope::isolated_imports`].
pub fn call_scope_imports(clause: &Clause) -> Option<&[SmallName]> {
    match clause {
        Clause::CallSubquery { scope, .. } => scope.isolated_imports(),
        _ => None,
    }
}

/// The names a `CALL (vars) { … }` clause's import list reads from the
/// enclosing row — derived from [`call_scope_imports`] and consulted by
/// [`super::OuterNameSink`], [`crate::clause_read_vars`], and the subquery
/// mention walk ([`crate::exists_outer_vars`]). The body is not entered here;
/// it reaches the enclosing row only through the import
/// (`COUNT { CALL (n) { RETURN 1 AS q } RETURN q }` mentions `n` nowhere
/// else, REL8-2028).
pub(crate) fn call_import_vars(clause: &Clause) -> &[SmallName] {
    call_scope_imports(clause).unwrap_or(&[])
}

/// Every pattern anchor name carried by `clause`'s patterns — the one
/// clause-to-anchor projection shared by [`clause_read_vars`] and
/// [`super::OuterNameSink`].
pub(super) fn clause_anchor_names(clause: &Clause) -> impl Iterator<Item = SmallName> + '_ {
    clause_patterns(clause)
        .iter()
        .flat_map(pattern_anchor_variables)
}

/// The patterns one clause carries — the one per-clause selection of the
/// pattern vocabulary, exhaustive over [`Clause`] so a new pattern-carrying
/// variant is a compile error here instead of a silent miss at every
/// consumer (the executor's read-set walk, the MATCH trim, and the planner's
/// scoped leaf walker all read it).
pub fn clause_patterns(clause: &Clause) -> &[crate::PathPattern] {
    match clause {
        Clause::Match { patterns, .. } | Clause::Create { patterns, .. } => patterns,
        Clause::Merge { pattern, .. } => std::slice::from_ref(pattern),
        Clause::Catalog(_)
        | Clause::Call { .. }
        | Clause::Delete { .. }
        | Clause::Set { .. }
        | Clause::Remove { .. }
        | Clause::With { .. }
        | Clause::Unwind { .. }
        | Clause::Return { .. }
        | Clause::CreateIndex { .. }
        | Clause::DropIndex { .. }
        | Clause::ShowIndexes
        | Clause::Finish
        | Clause::LoadCsv { .. }
        | Clause::CallSubquery { .. }
        | Clause::Conditional { .. }
        | Clause::Foreach { .. }
        | Clause::Use { .. } => &[],
    }
}

/// Every name one clause reads from the incoming row, without descending
/// into a nested body or projection: every pattern's anchor variables, any
/// `CALL (vars)` import list, and every direct expression slot the one
/// clause walk ([`walk_clause`] under [`WalkDescent::DirectSlots`]) visits —
/// walking each pattern's expressions once rather than via both
/// `path_pattern_mentions` and `walk_clause`. A projection (`WITH`/`RETURN`,
/// skipped under `DirectSlots` because each caller owns its projection
/// position policy), a conditional body and a `FOREACH`/`CALL { }` body are
/// the caller's to enter.
pub fn clause_read_vars(clause: &Clause, out: &mut HashSet<String>) {
    let mut names = HashSet::new();
    clause_read_var_names(clause, &mut names);
    out.extend(names.into_iter().map(|n| n.to_string()));
}

/// Typed `SmallName` counterpart to [`clause_read_vars`], the single canonical
/// clause read-set walk.
pub fn clause_read_var_names(clause: &Clause, out: &mut HashSet<SmallName>) {
    out.extend(clause_anchor_names(clause));
    out.extend(call_import_vars(clause).iter().cloned());
    let mut expr_names = std::collections::BTreeSet::new();
    let Ok(()) = drive_direct_sink(
        &mut |expr| {
            crate::walk::expr_var_names(expr, &mut expr_names);
            Ok::<(), Infallible>(())
        },
        |sink| walk_clause(clause, false, sink),
    );
    out.extend(expr_names);
}

/// Shallow slot sink shared by [`clause_read_vars`] and
/// [`try_for_each_pattern_expr`]: rides the one canonical clause/pattern
/// traversal under [`WalkDescent::DirectSlots`], carrying any callback `Err`
/// as the [`ControlFlow::Break`] payload so the stop signal and error cannot
/// diverge. Under `DirectSlots`, `walk_clause` visits only direct branch
/// predicates on `Clause::Conditional` and does not descend into bodies, so
/// `on_invalid_conditional` is never reached.
struct DirectExprSink<'v, F> {
    visit: &'v mut F,
}

impl<'v, 'a, F, E> ClauseVisitor<'a, E> for DirectExprSink<'v, F>
where
    F: FnMut(&'a Expr) -> std::result::Result<(), E>,
{
    fn descent(&self) -> WalkDescent {
        WalkDescent::DirectSlots
    }

    fn on_expr(&mut self, expr: &'a Expr, _role: ExprRole) -> ControlFlow<E> {
        result_to_control((self.visit)(expr))
    }
}

fn drive_direct_sink<'a, F, E>(
    visit: &mut F,
    run: impl FnOnce(&mut DirectExprSink<'_, F>) -> ControlFlow<E>,
) -> std::result::Result<(), E>
where
    F: FnMut(&'a Expr) -> std::result::Result<(), E>,
{
    control_to_result(run(&mut DirectExprSink { visit }))
}

/// Visit every top-level expression directly attached to `pattern` (payload
/// fields and pattern `WHERE`), without descending inside each expression.
/// Rides [`walk_pattern`] directly so pattern slot enumeration lives in one
/// place.
pub fn try_for_each_pattern_expr<'a>(
    pattern: &'a PathPattern,
    visit: &mut impl FnMut(&'a Expr) -> Result<()>,
) -> Result<()> {
    drive_direct_sink(visit, |sink| walk_pattern(pattern, ExprRole::Read, sink))
}

/// Walk one clause's direct slots and, when `visitor.descent()` walks
/// projections and nested bodies, its projections and nested query/clause
/// bodies.
pub(super) fn walk_clause<'a, B, V: ClauseVisitor<'a, B>>(
    clause: &'a Clause,
    nested: bool,
    visitor: &mut V,
) -> ControlFlow<B> {
    visitor.on_clause(clause, nested)?;
    match clause {
        Clause::Match {
            patterns,
            where_clause,
            search,
            ..
        } => {
            for pattern in patterns {
                walk_pattern(pattern, ExprRole::Read, visitor)?;
            }
            if let Some(search) = search {
                // The source spec's expressions run before SEARCH binds its
                // names, followed by `post_where` (ADR-0678).
                search.walk_steps(&mut |step| match step {
                    SearchStep::Expr(expr) => walk_expr(expr, ExprRole::Read, visitor),
                    SearchStep::Bind => {
                        visitor.on_clause_phase(clause, ClausePhase::SearchBound(search))
                    }
                })?;
            }
            if let Some(where_clause) = where_clause {
                walk_expr(where_clause, ExprRole::Read, visitor)?;
            }
        }
        // A write target's own payload names what the statement brings
        // into existence, so it is a write target, not read evidence.
        Clause::Create { patterns, .. } => {
            for pattern in patterns {
                walk_pattern(pattern, ExprRole::WriteTarget, visitor)?;
            }
        }
        Clause::Merge {
            pattern,
            on_create,
            on_match,
            ..
        } => {
            walk_pattern(pattern, ExprRole::WriteTarget, visitor)?;
            for item in on_create.iter().chain(on_match) {
                walk_set_item(item, visitor)?;
            }
        }
        Clause::Call {
            args, where_clause, ..
        } => {
            for arg in args.args() {
                walk_expr(arg, ExprRole::Read, visitor)?;
            }
            visitor.on_clause_phase(clause, ClausePhase::CallYieldBound)?;
            if let Some(where_clause) = where_clause {
                walk_expr(where_clause, ExprRole::Read, visitor)?;
            }
        }
        Clause::Delete { expressions, .. } => {
            for expr in expressions {
                walk_expr(expr, ExprRole::Read, visitor)?;
            }
        }
        Clause::Set { items, .. } => {
            for item in items {
                walk_set_item(item, visitor)?;
            }
        }
        Clause::Remove { items, .. } => {
            for item in items {
                walk_remove_item(item, visitor)?;
            }
        }
        Clause::With { .. } | Clause::Return { .. } => {
            let slots = clause
                .projection_slots()
                .expect("With and Return clauses carry projection slots");
            walk_projection(clause, slots, visitor)?;
        }
        Clause::Unwind { expression, .. } => walk_expr(expression, ExprRole::Read, visitor)?,
        Clause::LoadCsv { url, .. } => walk_expr(url, ExprRole::Read, visitor)?,
        Clause::CallSubquery {
            query,
            in_transactions,
            ..
        } => {
            if let Some(tx) = in_transactions {
                // The one slot enumeration lives in
                // `InTransactions::exprs`, so the walker cannot drift
                // from the planner's modifier checks. Walked before the
                // nested body so every clause walks its own slots before
                // descending into nested bodies.
                for expr in tx.exprs() {
                    walk_expr(expr, ExprRole::Read, visitor)?;
                }
            }
            visitor.on_nested_query(clause, query)?;
        }
        Clause::Conditional {
            branches,
            else_query,
        } => {
            if !visitor.descent().walks_projections_and_bodies() {
                for (predicate, _) in branches {
                    walk_expr(predicate, ExprRole::Read, visitor)?;
                }
            } else {
                let arms = match try_conditional_arm_bodies(branches, else_query.as_deref()) {
                    Ok(arms) => arms,
                    Err(err) => {
                        return ControlFlow::Break(visitor.on_invalid_conditional(clause, err));
                    }
                };
                for (predicate, query) in arms {
                    if let Some(predicate) = predicate {
                        walk_expr(predicate, ExprRole::Read, visitor)?;
                    }
                    visitor.on_nested_query(clause, query)?;
                }
            }
        }
        Clause::Foreach {
            variable,
            list,
            clauses,
            ..
        } => {
            walk_expr(list, ExprRole::Read, visitor)?;
            visitor.on_foreach(clause, variable, clauses)?;
        }
        Clause::Use { graph } => walk_expr(graph, ExprRole::Read, visitor)?,
        Clause::Catalog(_)
        | Clause::CreateIndex { .. }
        | Clause::DropIndex { .. }
        | Clause::ShowIndexes
        | Clause::Finish => {}
    }
    visitor.on_clause_exit(clause, nested)
}

/// The shared projection shape of `WITH` and `RETURN`; every position is a
/// read. Skipped under [`WalkDescent::DirectSlots`] so direct-slot callers
/// do not enter projections.
fn walk_projection<'a, B, V: ClauseVisitor<'a, B>>(
    clause: &'a Clause,
    slots: ProjectionSlots<'a>,
    visitor: &mut V,
) -> ControlFlow<B> {
    if !visitor.descent().walks_projections_and_bodies() {
        return ControlFlow::Continue(());
    }
    for expr in slots
        .items
        .iter()
        .map(|item| &item.expr)
        .chain(slots.group_by.into_iter().flatten())
    {
        walk_expr(expr, ExprRole::Read, visitor)?;
    }
    visitor.on_clause_phase(clause, ClausePhase::ProjectionTail(slots.items))?;
    for expr in slots
        .order
        .iter()
        .map(|item| &item.expr)
        .chain(slots.skip)
        .chain(slots.limit)
        .chain(slots.where_clause)
    {
        walk_expr(expr, ExprRole::Read, visitor)?;
    }
    ControlFlow::Continue(())
}

/// A `SET` item: the target is a write target, the value a read (so
/// `SET n.key = n.other` still reads `other` — ADR-0363 decision 13).
fn walk_set_item<'a, B, V: ClauseVisitor<'a, B>>(
    item: &'a SetItem,
    visitor: &mut V,
) -> ControlFlow<B> {
    match item {
        SetItem::Property { target, value }
        | SetItem::ReplaceAll { target, value }
        | SetItem::MergeMap { target, value }
        | SetItem::LabelsFunction { target, value, .. } => {
            walk_expr(target, ExprRole::WriteTarget, visitor)?;
            walk_expr(value, ExprRole::Read, visitor)
        }
        SetItem::Labels { target, labels } => {
            walk_expr(target, ExprRole::WriteTarget, visitor)?;
            for label in labels {
                walk_label_expr(label, ExprRole::WriteTarget, visitor)?;
            }
            ControlFlow::Continue(())
        }
    }
}

/// A `REMOVE` item: every position is a write target.
fn walk_remove_item<'a, B, V: ClauseVisitor<'a, B>>(
    item: &'a RemoveItem,
    visitor: &mut V,
) -> ControlFlow<B> {
    match item {
        RemoveItem::Property { target } => walk_expr(target, ExprRole::WriteTarget, visitor),
        RemoveItem::Labels { target, labels } => {
            walk_expr(target, ExprRole::WriteTarget, visitor)?;
            for label in labels {
                walk_label_expr(label, ExprRole::WriteTarget, visitor)?;
            }
            ControlFlow::Continue(())
        }
    }
}
