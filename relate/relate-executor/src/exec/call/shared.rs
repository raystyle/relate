//! The shared-execution fast path for import-invariant `CALL { … }` bodies
//! (LABS-198): when a body never *computes* from its imported variables
//! (they appear, if at all, only as same-name pass-through projection
//! items), every per-row execution returns the same rows, so one execution
//! on the first row's seed is merged against every outer row instead of
//! re-running the body per row.
//!
//! Row equivalence with `call_subquery_row` holds because the body's rows
//! carry no information from the seed beyond same-name pass-through
//! columns, whose values the merge takes from the outer row (the per-row
//! path's imported-name exclusion rule). The analysis lives in the
//! executor rather than the planner because the check set is not static:
//! for the naked `CALL { }` form it is the arms' leading importing `WITH`
//! names, read off the runtime outer rows (plus their homogeneity), known
//! only at execution.

use std::collections::HashSet;

use relate_core::Result;
use relate_ir::{expr_vars, Clause, Expr, Projection, Query};

use crate::exec::scope::{terminal_return_items, BodySeed};
use crate::overlay::ExecGraph;
use crate::row::Row;

/// What one shared execution of a `CALL { … }` body needs: the single seed
/// row — the first outer row's bindings. Every per-row fact the fast path
/// needs derives from it, so the checked names are the seed's keys (one
/// spelling, not a parallel set).
pub(super) struct SharedExecution {
    /// The single seed row: the first outer row's bindings.
    pub(super) seed: BodySeed,
}

impl SharedExecution {
    /// Outer names the body must not *compute* from (bare same-name
    /// pass-through projections excepted) for one shared execution to be
    /// row-equivalent. Exactly the seed's keys ([`BodySeed::key_set`]): for
    /// a `(vars)` scope the seed is built from exactly those names, and for
    /// the naked form from its arms' leading importing `WITH` names
    /// ([`super::naked_import_row`]). The merge reads the body's import
    /// form instead (`scope_imports`, as the per-row path does): a
    /// body-exported column colliding with an import is a same-name
    /// pass-through (a body that rebinds the name is declined as not
    /// import-invariant), so either merge keeps the outer row's value.
    pub(super) fn check(&self) -> HashSet<String> {
        self.seed.key_set()
    }
}

/// Whether the shared-execution fast path may apply to one CALL clause —
/// the eligibility half alone, stated once: a `Wildcard` scope never
/// shares (per-row key sets may differ), a UNION body under the naked
/// form never shares (its arms can import different sets, which one
/// shared execution cannot express), and a local-callable typed import
/// never shares (the declared parameter types are checked per row
/// against each row's own values, so one shared execution cannot carry
/// the check). The decision needs only the first row: the naked form's
/// requirement that every outer row share its schema is checked row by
/// row as the rows open ([`same_schema`]), so a streamed input is never
/// scanned ahead. The seed the fast path then runs on is built by the
/// per-row path's own [`super::scope_seed`] — one seed policy, never a
/// second spelling of the `CallScope` dispatch.
pub(super) fn shared_execution_plan(
    graph: &ExecGraph<'_>,
    spec: &super::SubquerySpec<'_>,
    first: &Row,
) -> Result<Option<SharedExecution>> {
    let eligible = match spec.scope {
        relate_ir::CallScope::Vars(vars) => !vars.is_empty() && spec.typed_imports.is_empty(),
        relate_ir::CallScope::None => spec.query.parts.len() == 1,
        relate_ir::CallScope::Wildcard => false,
    };
    if !eligible {
        return Ok(None);
    }
    Ok(Some(SharedExecution {
        seed: super::scope_seed(graph, spec, first)?,
    }))
}

/// Whether sharing one body result needs every outer row to have the first
/// row's schema: only the naked form, whose seed derives from the rows'
/// own keys. A pass-through name missing from some outer row would gain a
/// null export per row that the shared merge's exclusion would instead
/// keep absent, so such a row runs the per-row path.
pub(super) fn needs_homogeneous_input(scope: &relate_ir::CallScope) -> bool {
    matches!(scope, relate_ir::CallScope::None)
}

/// The outer rows' one schema test: key-set equality (row keys are unique,
/// so length-plus-containment — no per-row set allocation).
pub(super) fn same_schema(first: &Row, row: &Row) -> bool {
    row.len() == first.len() && row.keys().all(|k| first.contains_key(k))
}

/// An expression is body-safe when it references no checked variable. The
/// two whole-body expression policies (no nondeterministic calls, no
/// scope-bearing variants) run in the same one `walk_query` traversal in
/// [`import_invariant_body`], so the per-position checks here stay
/// variables-only.
fn body_safe_expr(expr: &Expr, check: &HashSet<String>) -> bool {
    let mut vars = HashSet::new();
    expr_vars(expr, &mut vars);
    vars.is_disjoint(check)
}

/// A projection item is import-safe when it is `*`, computes nothing from
/// the checked variables, or passes one through under its own name. A
/// renamed pass-through (`WITH i AS j`) would need per-row value patching
/// the shared path does not do, so it disqualifies the body.
fn body_safe_item(item: &Projection, check: &HashSet<String>) -> bool {
    match &item.expr {
        Expr::Star => true,
        // Text-read bridge against the String-keyed safety vocabulary.
        Expr::Variable(name) if name.with_str(|text| check.contains(text)) => {
            item.alias.as_ref().is_none_or(|a| a == name)
        }
        expr => body_safe_expr(expr, check),
    }
}

/// A pattern is body-safe when no checked name is *mentioned* anywhere in
/// it (`path_pattern_mentions`, the canonical IR walker): a mention in any
/// expression is a computation from the outer row, and a mention as a
/// pattern variable is a *correlation* (`MATCH (p)` with `p` imported
/// matches that one node), never a fresh binding — rebinding an outer name
/// is a compile error everywhere else. Shape eligibility is the IR's own
/// fact: `needs_gpm` covers path modes, selectors, predicates and
/// quantified/elements-only forms, and `shortestPath` goes through its own
/// engine — those shapes keep the fast path off rather than exercise one
/// more shape.
fn body_safe_pattern(pattern: &relate_ir::PathPattern, check: &HashSet<String>) -> bool {
    if pattern.needs_gpm() || pattern.is_shortest_path_function {
        return false;
    }
    let mut mentioned = HashSet::new();
    relate_ir::path_pattern_mentions(pattern, &mut mentioned);
    mentioned.is_disjoint(check)
}

/// Shared projection-shape check for `WITH`/`RETURN`: every item is
/// import-safe and no ordering, positional window, or explicit grouping key
/// computes from the checked variables. (SKIP/LIMIT themselves are allowed:
/// an import-invariant body produces the same row stream per outer row, so
/// the same window is selected.)
fn body_safe_projection(
    items: &[Projection],
    order: &[relate_ir::OrderItem],
    skip: &Option<Expr>,
    limit: &Option<Expr>,
    group_by: &Option<Vec<Expr>>,
    check: &HashSet<String>,
) -> bool {
    items.iter().all(|item| body_safe_item(item, check))
        && order.iter().all(|o| body_safe_expr(&o.expr, check))
        && skip.as_ref().is_none_or(|e| body_safe_expr(e, check))
        && limit.as_ref().is_none_or(|e| body_safe_expr(e, check))
        && group_by
            .as_ref()
            .is_none_or(|keys| keys.iter().all(|k| body_safe_expr(k, check)))
}

/// Per-clause shape eligibility: read-only, position-insensitive clauses
/// whose expressions compute nothing from the checked variables.
fn body_safe_clause(clause: &Clause, check: &HashSet<String>) -> bool {
    match clause {
        Clause::Match {
            patterns,
            where_clause,
            search,
            ..
        } => {
            search.is_none()
                && where_clause
                    .as_ref()
                    .is_none_or(|w| body_safe_expr(w, check))
                && patterns.iter().all(|p| body_safe_pattern(p, check))
        }
        Clause::Unwind { expression, .. } => body_safe_expr(expression, check),
        Clause::With {
            items,
            order,
            skip,
            limit,
            where_clause,
            group_by,
            ..
        } => {
            body_safe_projection(items, order, skip, limit, group_by, check)
                && where_clause
                    .as_ref()
                    .is_none_or(|w| body_safe_expr(w, check))
        }
        Clause::Return {
            items,
            order,
            skip,
            limit,
            group_by,
            ..
        } => body_safe_projection(items, order, skip, limit, group_by, check),
        _ => false,
    }
}

/// Whether a `CALL { … }` body computes nothing from the checked variables
/// (they appear, if at all, only as same-name pass-through projection
/// items), making its result rows identical for every outer row — the
/// precondition for sharing one execution across all of them. Restricted
/// to a single UNION-free part ending in `RETURN`; anything else keeps
/// per-row execution.
///
/// One exhaustive `walk_query` traversal applies all three policies (its
/// matches fail compilation when the IR grows a variant): per-clause shape
/// eligibility (`on_clause`), and two whole-body expression policies
/// (`on_expr`): no nondeterministic call anywhere — one canonical
/// classification, `eval::is_nondeterministic`, beside the dispatch table;
/// a shared execution samples clock/entropy once instead of per outer row
/// — and no scope-bearing expression variant (`EXISTS`/`COUNT`/`COLLECT`
/// subqueries, pattern predicates/comprehensions, shortestPath — the one
/// vocabulary is `Expr::is_scope_bearing` beside `Expr::children`), whose
/// interiors execute per row with their own scope semantics that sharing
/// does not analyze. Nested bodies cannot produce false verdicts from the
/// folded `on_clause`: a nested query exists only under a clause or
/// expression this same walk already refuses.
pub(super) fn import_invariant_body(query: &Query, check: &HashSet<String>) -> bool {
    if !query.is_single_flat_part() {
        return false;
    }
    if terminal_return_items(&query.parts[0]).is_none() {
        return false;
    }
    let mut clauses_clean = true;
    let mut exprs_clean = true;
    relate_ir::walk_query(
        query,
        &mut |clause| clauses_clean &= body_safe_clause(clause, check),
        &mut |expr| {
            exprs_clean &= !crate::eval::is_row_unstable_node(expr);
        },
        &mut |_| {},
    );
    clauses_clean && exprs_clean
}
