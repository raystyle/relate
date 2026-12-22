//! The plan-descent seam set, split from the plan model
//! (LABS-311 size gate): the full-descent walks, their part-granular
//! and not-yet-planned forms, the walk-and-accumulate booleans, and the
//! terminal-`RETURN` item derivation — every consumer of "visit the
//! plan" lives here, so a nesting position gained by the model's stage
//! recursion surfaces in every walk the same day.

use relate_ir::{Clause, Expr, Query, ValueClause};

use super::LogicalPlan;

/// The canonical way to visit every clause of a [`LogicalPlan`]: each
/// part's clause tree via [`relate_ir::walk_clauses`] — UNION arms are
/// parts, and `CALL { … }` subqueries, `WHEN`/`ELSE` branches, `FOREACH`
/// bodies and expression subqueries are all descended into — recursing
/// into `NEXT` stages. Hand-rolling a `plan.parts` + `plan.next` recursion
/// instead of calling this is how coverage of a nesting position gets
/// dropped.
pub fn walk_plan_clauses<'a>(plan: &'a LogicalPlan, on_clause: &mut impl FnMut(&'a Clause)) {
    walk_plan(plan, on_clause, &mut |_| {}, &mut |_| {});
}

/// [`walk_plan_clauses`]' full-descent walk, seeing every expression of
/// the plan (the expression half of the private [`walk_plan`]): the same
/// coverage — UNION arms, `NEXT` stages, subqueries, branches, `FOREACH`
/// bodies and pattern payloads — one expression at a time. The
/// connection-thread fast path's predicate (ADR-0504, `crate::inline`)
/// reads it; clause-granular analyses keep [`walk_plan_clauses`].
pub(crate) fn walk_plan_exprs<'a>(plan: &'a LogicalPlan, on_expr: &mut impl FnMut(&'a Expr)) {
    walk_plan(plan, &mut |_| {}, on_expr, &mut |_| {});
}

/// The fallible form of [`walk_plan_exprs`]: `on_expr` judges each
/// expression of the plan, and the first error is the walk's answer (the
/// later expressions are not judged). The executor's compile-time
/// builtin-call check reads it.
pub fn try_walk_plan_exprs<'a>(
    plan: &'a LogicalPlan,
    on_expr: &mut impl FnMut(&'a Expr) -> relate_core::Result<()>,
) -> relate_core::Result<()> {
    let mut result = Ok(());
    walk_plan_exprs(plan, &mut |expr| {
        if result.is_ok() {
            result = on_expr(expr);
        }
    });
    result
}

/// [`walk_plan_clauses`]' full-descent walk, seeing every expression of
/// the plan as well as every clause — the stage's and parts' VALUE
/// definitions included, their binding expressions walked where the plan
/// carries them and their binding names handed to `on_binding` (the IR
/// walk's own sink, so a reader that needs the names — the executor's
/// declared-name seeding — never re-descends for them). Walks each stage
/// exactly as the IR's own query walk does — the stage's VALUE
/// definitions, then each part's definitions and clause tree, in stage
/// order — so expression order ([`plan_parameter_names`]' first
/// appearance) is the IR walk's own.
pub fn walk_plan<'a>(
    plan: &'a LogicalPlan,
    on_clause: &mut impl FnMut(&'a Clause),
    on_expr: &mut impl FnMut(&'a Expr),
    on_binding: &mut impl FnMut(&relate_names::SmallName),
) {
    for stage in plan.stages() {
        relate_ir::walk_value_clauses(&stage.value_defs, on_clause, on_expr, on_binding);
        for part in &stage.parts {
            relate_ir::walk_value_clauses(&part.value_defs, on_clause, on_expr, on_binding);
            relate_ir::walk_clauses(&part.clauses, on_clause, on_expr, on_binding);
        }
    }
}

/// The plan-level VALUE-definition traversal — [`walk_plan`]'s VALUE
/// half as its own walk: every VALUE definition clause the plan
/// carries, one clause at a time, over the same enumeration the clause
/// half rides — each stage's own list ([`LogicalPlan::stages`]), each
/// part's brace-isolated list and every nested body's (a `CALL { … }`
/// body, a `WHEN`/`ELSE` arm, an expression subquery, at any depth, via
/// [`relate_ir::walk_clauses_value_defs`]' descent) through
/// [`LogicalPlan::parts`], the one stage→part flatten — so a consumer
/// collecting per-VALUE-definition facts (the plan-cache hit veto's pin
/// walk, [`crate::hit_veto`]) and the sites it judges over
/// [`walk_plan_clauses`] can never cover different subtrees.
pub(crate) fn walk_plan_value_defs<'a>(
    plan: &'a LogicalPlan,
    visit: &mut impl FnMut(&'a ValueClause),
) {
    for stage in plan.stages() {
        for value_clause in &stage.value_defs {
            visit(value_clause);
        }
    }
    for part in plan.parts() {
        for value_clause in &part.value_defs {
            visit(value_clause);
        }
        // The IR walk's own early-exit protocol is inert here — this walk
        // visits every definition — so the sink always continues.
        let _ = relate_ir::walk_clauses_value_defs(&part.clauses, &mut |def| {
            visit(def);
            std::ops::ControlFlow::Continue(())
        });
    }
}

/// The parameter names `plan` references (`$name`), each once, in first
/// appearance over the single [`walk_plan`] descent (clauses and
/// expressions in IR visit order): the walk's own coverage (UNION arms,
/// `NEXT` stages, subqueries, branches, `FOREACH` bodies and pattern
/// payloads), plus the catalog/admin family's references read from the
/// retained parser clause at its own visit site (REL8-1843: the IR walk
/// reads it as a leaf; [`relate_parser::catalog_parameter_names`] is the
/// answer). The facade checks them against the supplied parameters
/// before dispatch (ADR-0308).
pub fn plan_parameter_names(plan: &LogicalPlan) -> Vec<&str> {
    // One descent: the IR walk's expressions plus the catalog/admin
    // family's own references (REL8-1843: the retained parser clause is a
    // leaf to the IR walk, so [`relate_parser::catalog_parameter_names`]
    // reads it).
    let names = std::cell::RefCell::new(Vec::new());
    walk_plan(
        plan,
        &mut |clause| {
            if let Clause::Catalog(inner) = clause {
                let mut names = names.borrow_mut();
                for name in relate_parser::catalog_parameter_names(inner) {
                    relate_ir::push_unique(&mut names, name);
                }
            }
        },
        &mut |expr| {
            if let Expr::Parameter(name) = expr {
                relate_ir::push_unique(&mut names.borrow_mut(), name);
            }
        },
        &mut |_| {},
    );
    names.into_inner()
}

/// The parameters `plan` references that `is_declared` rejects — the
/// ADR-0308 missing-parameter predicate in one place (used by admission
/// gating, `01N60` notifications, and `db.ontology.set` tool linting).
///
/// The order is [`plan_parameter_names`]' — first appearance, each once.
pub fn plan_missing_parameters_where(
    plan: &LogicalPlan,
    is_declared: impl Fn(&str) -> bool,
) -> Vec<&str> {
    plan_parameter_names(plan)
        .into_iter()
        .filter(|name| !is_declared(name))
        .collect()
}

/// The parameters `plan` references but `params` does not supply — the
/// `BTreeMap` specialization of [`plan_missing_parameters_where`].
pub fn plan_missing_parameters<'a>(
    plan: &'a LogicalPlan,
    params: &std::collections::BTreeMap<String, relate_core::Value>,
) -> Vec<&'a str> {
    plan_missing_parameters_where(plan, |name| params.contains_key(name))
}

/// The canonical way to visit a [`LogicalPlan`] PART BY PART: each part's
/// TOP-LEVEL clause slice (UNION arms are parts), recursing into `NEXT`
/// stages — with no descent into `CALL { … }` bodies, `WHEN`/`ELSE`
/// branches, `FOREACH` bodies or expression subqueries.
///
/// This is deliberately NOT [`walk_plan_clauses`]'s coverage: analyses that
/// reason per part over top-level clauses only (e.g. the `system`-namespace
/// 42N17 offender collection, where a read MATCH nested in an expression
/// subquery attached to a standalone CALL stays allowed) must use this walk
/// so the part-vs-`NEXT` recursion lives in exactly one place. If your
/// analysis needs the nested positions, use [`walk_plan_clauses`] instead.
pub fn walk_plan_parts<'a>(plan: &'a LogicalPlan, on_part: &mut impl FnMut(&'a [Clause])) {
    for part in plan.parts() {
        on_part(&part.clauses);
    }
}

/// The canonical way to visit a not-yet-planned [`Query`] PART BY PART —
/// the `ir::Query` analog of [`walk_plan_parts`]: each part's TOP-LEVEL
/// clause slice (UNION arms are parts), recursing into `NEXT` stages —
/// with no descent into `CALL { … }` bodies, `WHEN`/`ELSE` branches,
/// `FOREACH` bodies or expression subqueries.
///
/// Analyses that reason per part over the pre-plan IR (the access fold in
/// [`crate::access`], the validate.rs write / IN TRANSACTIONS sweeps) must
/// use this walk so the part-vs-`NEXT` recursion lives in exactly one
/// place. Queries nested inside a clause (`WHEN`/`ELSE` branch bodies,
/// `CALL { … }`, `FOREACH`) are the CALLER's recursion: the walk yields
/// the clause slices, and the clause handler decides which nested
/// [`Query`]s to descend into (as [`crate::access`]'s `WHEN`/`ELSE`
/// handling does).
pub fn walk_query_parts<'a>(query: &'a Query, on_part: &mut impl FnMut(&'a [Clause])) {
    for part in &query.parts {
        on_part(&part.clauses);
    }
    if let Some(next) = query.next.as_deref() {
        walk_query_parts(next, on_part);
    }
}

/// Whether any clause of `plan` (via [`walk_plan_clauses`]) satisfies
/// `pred` — the one walk-and-accumulate boolean over plan clauses, so
/// classifiers stay one-line predicates instead of hand-rolling
/// `let mut found = false; … found |= …; found`.
pub fn plan_any_clause(plan: &LogicalPlan, pred: &mut impl FnMut(&Clause) -> bool) -> bool {
    let mut found = false;
    walk_plan_clauses(plan, &mut |clause| found |= pred(clause));
    found
}

/// Whether any TOP-LEVEL clause of a part of the statement itself — a UNION
/// arm or a `NEXT` stage, the canonical [`LogicalPlan::parts`] flatten —
/// satisfies `pred`: the part-granular sibling of [`plan_any_clause`], which
/// also descends into nested constructs (`CALL { … }` bodies, branches,
/// expression subqueries). The one spelling of "this clause heads or sits in
/// a part, not only inside something nested".
pub(crate) fn plan_any_part_level_clause(
    plan: &LogicalPlan,
    pred: impl Fn(&Clause) -> bool,
) -> bool {
    plan.parts().any(|part| part.clauses.iter().any(&pred))
}

/// [`plan_any_clause`]' expression half — the one walk-and-accumulate
/// boolean over plan expressions (the full-descent coverage of
/// [`walk_plan_exprs`]), so expression classifiers stay one-line
/// predicates the same way clause classifiers do.
pub(crate) fn plan_any_expr(plan: &LogicalPlan, pred: &mut impl FnMut(&Expr) -> bool) -> bool {
    let mut found = false;
    walk_plan_exprs(plan, &mut |expr| found |= pred(expr));
    found
}

/// The not-yet-planned [`Query`] analog of [`plan_any_clause`], riding
/// [`walk_query_parts`] (top-level clauses per part, `NEXT` stages; the
/// caller's predicate decides which nested queries to descend into).
pub fn query_any_clause(query: &Query, pred: &mut impl FnMut(&Clause) -> bool) -> bool {
    let mut found = false;
    walk_query_parts(query, &mut |part| found |= part.iter().any(&mut *pred));
    found
}

/// The not-yet-planned [`Query`] analog of [`plan_any_expr`]: whether any
/// expression of the query satisfies `pred`, riding
/// [`relate_ir::walk_query`]'s full descent (subquery bodies included).
pub(crate) fn query_any_expr(query: &Query, pred: &mut impl FnMut(&Expr) -> bool) -> bool {
    let mut found = false;
    relate_ir::walk_query(
        query,
        &mut |_| {},
        &mut |expr| found |= pred(expr),
        &mut |_| {},
    );
    found
}

/// The whole-item expressions of the statement's terminal `RETURN`s: the
/// final stage's every part's terminal `RETURN` items — the positions
/// that are only output, never an operand of anything further, the
/// list-subscript hit veto's exemption (ADR-0789,
/// [`crate::hit_veto`]). The final-stage reasoning is
/// [`super::plan_output_names`]' own (a stage with a `NEXT` successor
/// projects intermediate columns; the last stage's `RETURN` is the
/// statement's output), and the terminal-`RETURN` enumeration is the
/// one shared spelling ([`crate::names::terminal_clauses_return_items`],
/// a conditional tail's arm bodies' final stages included), so the
/// exemption, the output-name derivation and the validate layer's tail
/// rules all read the one notion of which `RETURN` is the statement's.
/// A part whose last clause is no `RETURN` and no conditional tail
/// contributes nothing.
pub(crate) fn plan_terminal_return_exprs(plan: &LogicalPlan) -> Vec<&Expr> {
    plan.stages()
        .last()
        .into_iter()
        .flat_map(|stage| stage.parts.iter())
        .flat_map(|part| crate::names::terminal_clauses_return_items(&part.clauses))
        .map(|(_, item)| &item.expr)
        .collect()
}
