//! Leading constant-`WITH` propagation and elision.
//!
//! When a top-level entering-row-free query part opens with a plain
//! `WITH <const> AS <var>, …` (no `DISTINCT`, `GROUP BY`, `WHERE`, `ORDER BY`,
//! `SKIP`, or `LIMIT`), every bound variable has a single row-invariant value.
//! Substituting those constants into the downstream clauses and eliding the
//! leading `WITH` exposes concrete literals and parameters to `PatternStats`,
//! `hoist_match_inline_where`, `fold_where`, `order_patterns`, and
//! `plan_match_strategies` (unlocking `WcojIntersect` and `MorselPipeline`).
//!
//! Runs after bind/validation (`validate_query_with_env`) and only on the
//! first stage's top-level `query.parts` — never on `NEXT` stages, `CALL`
//! subqueries, `WHEN`/`ELSE` branches, or `EXISTS`/`COUNT`/`COLLECT`
//! subqueries.

use std::collections::{BTreeSet, HashMap, HashSet};

use relate_ir::{
    ChildScope, Clause, Expr, MapProjectionItem, PathPattern, Projection, Query, UnaryOp,
    WithOrigin,
};
use relate_names::SmallName;

use crate::rewrite_exprs::{self, ClauseRewriter};

/// Maximum AST node count of a single constant expression in a leading `WITH`.
pub(crate) const MAX_CONST_EXPR_NODES: usize = 64;

/// Maximum cumulative AST nodes substituted across one query part.
pub(crate) const MAX_TOTAL_SUBST_NODES: usize = 1024;

#[derive(Clone)]
struct ConstBinding {
    expr: Expr,
    nodes: usize,
    /// What a use site that is evaluated repeatedly substitutes. For a
    /// list/map constant it is the value pre-built once as an `Arc`-backed
    /// [`Expr::RuntimeValue`] — the literal form is rebuilt (every element
    /// evaluated, the container collected) at each evaluation of its use
    /// site: once per element inside a `reduce` or comprehension body, once
    /// per row in a projection; the shared form is a pointer clone. For a
    /// scalar, or a structured constant the planner cannot fold to a value
    /// (a client `$param` element), it is the literal itself.
    shared: Expr,
}

/// Which form of a constant a use site substitutes. The literal survives
/// only where the planner consumes it — a `MATCH` pattern or `WHERE`,
/// outside any `reduce`/comprehension body — so seek and `IN`-list folding
/// (the reason the pass exists) still see concrete values; every other
/// site takes the shared pre-built value.
#[derive(Clone, Copy)]
enum Form {
    Literal,
    Shared,
}

impl ConstBinding {
    fn new(expr: Expr, nodes: usize) -> Self {
        let shared = match expr {
            Expr::List(_) | Expr::Map(_) => crate::literal::static_arg_value(&expr)
                .map_or_else(|| expr.clone(), Expr::RuntimeValue),
            _ => expr.clone(),
        };
        Self {
            expr,
            nodes,
            shared,
        }
    }

    fn form(&self, form: Form) -> &Expr {
        match form {
            Form::Literal => &self.expr,
            Form::Shared => &self.shared,
        }
    }
}

#[derive(Default)]
struct SubstState {
    substituted: HashSet<SmallName>,
    total_nodes: usize,
}

impl SubstState {
    fn record(&mut self, name: &SmallName, binding: &ConstBinding, form: Form) -> Option<Expr> {
        self.total_nodes = self.total_nodes.saturating_add(binding.nodes);
        if self.total_nodes > MAX_TOTAL_SUBST_NODES {
            return None;
        }
        self.substituted.insert(name.clone());
        Some(binding.form(form).clone())
    }
}

/// Propagate and elide a leading constant `WITH` clause on one top-level
/// entering-row-free clause list. Leaves `clauses` untouched whenever any
/// eligibility or preservation guard declines. `has_value_consts` states
/// whether VALUE constants are in force for this part (the stage's or
/// the part's own definitions): a part carrying any declines the fold
/// outright — the rewrite's equivalence argument is proven for parts
/// whose whole scope the clause list carries, and a VALUE part's
/// constants live outside it, advanced by the very `WITH` boundary the
/// elision would remove.
pub(crate) fn propagate_and_elide_leading_const_with(
    clauses: &mut Vec<Clause>,
    has_value_consts: bool,
) {
    if has_value_consts || clauses.len() < 2 {
        return;
    }
    let Some((mut active, param_bindings)) = extract_leading_const_with(&clauses[0]) else {
        return;
    };

    let mut rewritten = clauses[1..].to_vec();
    let mut state = SubstState::default();

    for clause in &mut rewritten {
        if active.is_empty() {
            break;
        }
        if !rewrite_clause(clause, &mut active, &mut state) {
            return;
        }
    }

    // Preserve `plan_parameter_names` / `plan_missing_parameters`: if any
    // leading binding carried a `$param` that was never substituted downstream,
    // eliding the `WITH` would silently drop that parameter from the plan.
    if param_bindings
        .iter()
        .any(|name| !state.substituted.contains(name))
    {
        return;
    }

    *clauses = rewritten;
}

/// Extract `(bindings, param_bindings)` if `clause` is an eligible leading
/// constant `WITH`.
fn extract_leading_const_with(
    clause: &Clause,
) -> Option<(HashMap<SmallName, ConstBinding>, HashSet<SmallName>)> {
    let Clause::With {
        distinct: false,
        group_by: None,
        items,
        order,
        skip: None,
        limit: None,
        where_clause: None,
        origin: WithOrigin::Explicit,
    } = clause
    else {
        return None;
    };
    if items.is_empty() || !order.is_empty() {
        return None;
    }

    let mut bindings = HashMap::with_capacity(items.len());
    let mut param_bindings = HashSet::new();
    for item in items {
        let alias = item.alias.as_ref()?;
        let nodes = const_expr_size(&item.expr)?;
        if mentions_parameter(&item.expr) {
            param_bindings.insert(alias.clone());
        }
        let binding = ConstBinding::new(item.expr.clone(), nodes);
        if bindings.insert(alias.clone(), binding).is_some() {
            return None;
        }
    }
    Some((bindings, param_bindings))
}

/// Whether `expr` reads a parameter anywhere — the one spelling of the
/// question both the extraction (a `$param` binding must be substituted or
/// the `WITH` kept) and the structured-constant guard ask.
fn mentions_parameter(expr: &Expr) -> bool {
    expr.any(&mut |e| matches!(e, Expr::Parameter(_)))
}

/// AST node count of a pure row-invariant constant, or `None` if `expr` is
/// not a pure constant or exceeds [`MAX_CONST_EXPR_NODES`].
///
/// Pure constants are [`Expr::is_seek_const`] literals/parameters, signed
/// numeric literals (`+1`, `-1`, `-3.5`), and list/map literals recursively
/// composed solely of pure constants — and, for those structured literals,
/// containing no parameter at all. A parameter inside a structured literal
/// is a plan-cache placeholder (ADR-0503) or a client value, bound afresh on
/// every execution of a cached plan: the shared pre-built form
/// ([`ConstBinding::shared`]) would freeze the planning statement's values
/// into the plan, so such a binding is not a constant here and the `WITH`
/// stays (its value is then read as an `Arc`-shared variable).
fn const_expr_size(expr: &Expr) -> Option<usize> {
    if expr.is_seek_const() {
        return Some(1);
    }
    match expr {
        Expr::Unary {
            op: UnaryOp::Plus | UnaryOp::Minus,
            expr: inner,
        } if matches!(inner.as_ref(), Expr::Int(_) | Expr::Float(_)) => Some(2),
        Expr::List(_) | Expr::Map(_) if mentions_parameter(expr) => None,
        Expr::List(items) => sum_const_sizes(items.iter()),
        Expr::Map(entries) => sum_const_sizes(entries.iter().map(|(_, value)| value)),
        _ => None,
    }
}

/// Accumulate the AST node size of a container (`List` or `Map`) plus its
/// children, returning `None` if any child is non-constant or the running
/// total exceeds [`MAX_CONST_EXPR_NODES`].
fn sum_const_sizes<'a>(items: impl Iterator<Item = &'a Expr>) -> Option<usize> {
    let mut total = 1usize;
    for item in items {
        total = total.checked_add(const_expr_size(item)?)?;
        if total > MAX_CONST_EXPR_NODES {
            return None;
        }
    }
    Some(total)
}

/// One substitution pass's context: the active constants, the form they
/// substitute in, and the recorded state — the trio every `subst` step
/// carries, as one value (a lambda body overrides it by struct update).
struct Subst<'a> {
    active: &'a HashMap<SmallName, ConstBinding>,
    form: Form,
    state: &'a mut SubstState,
}

impl ClauseRewriter for Subst<'_> {
    fn name_conflicts(&self, name: &SmallName) -> bool {
        self.active.contains_key(name)
    }

    fn rewrite_expr(&mut self, expr: &mut Expr) -> bool {
        self.expr_in_place(expr)
    }
}

/// Substitute `active` constants into one downstream clause. Returns `false`
/// to decline the whole rewrite without mutating the original clause list.
fn rewrite_clause(
    clause: &mut Clause,
    active: &mut HashMap<SmallName, ConstBinding>,
    state: &mut SubstState,
) -> bool {
    match clause {
        Clause::With {
            group_by,
            items,
            order,
            skip,
            limit,
            where_clause,
            ..
        } => {
            // Wildcard carries the elided names forward; unaliased items or
            // post-projection ORDER BY / WHERE / SKIP / LIMIT referencing an
            // active variable decline cleanly.
            if order
                .iter()
                .any(|item| expr_mentions_active(&item.expr, active))
                || skip
                    .as_ref()
                    .is_some_and(|expr| expr_mentions_active(expr, active))
                || limit
                    .as_ref()
                    .is_some_and(|expr| expr_mentions_active(expr, active))
                || where_clause
                    .as_ref()
                    .is_some_and(|expr| expr_mentions_active(expr, active))
                || !Subst::shared(active, state).projection(items, group_by)
            {
                return false;
            }
            // A non-wildcard WITH replaces the entire scope: every leading
            // constant is now either dropped or re-bound by this WITH.
            active.clear();
            true
        }
        Clause::Return {
            group_by,
            items,
            order,
            skip,
            limit,
            ..
        } => {
            let return_names: HashSet<String> = items
                .iter()
                .enumerate()
                .map(|(index, item)| item.output_name(index))
                .collect();
            let mut shared = Subst::shared(active, state);
            if !shared.projection(items, group_by)
                || !shared.opt_expr(skip)
                || !shared.opt_expr(limit)
            {
                return false;
            }
            if !order.is_empty() {
                // `RETURN a.x AS r ORDER BY r` resolves `r` to the projected
                // alias, not the leading WITH binding.
                let order_active: HashMap<SmallName, ConstBinding> = active
                    .iter()
                    .filter(|(name, _)| !name.with_str(|text| return_names.contains(text)))
                    .map(|(name, binding)| (name.clone(), binding.clone()))
                    .collect();
                let mut ordered = Subst::shared(&order_active, state);
                if !order
                    .iter_mut()
                    .all(|item| ordered.expr_in_place(&mut item.expr))
                {
                    return false;
                }
            }
            active.clear();
            true
        }
        // Only a `MATCH` keeps the literal form: its patterns and `WHERE`
        // feed the planner's seek and `IN`-list folding. Every other clause
        // evaluates its expressions per row, so it takes the shared value.
        other => {
            let form = if matches!(other, Clause::Match { .. }) {
                Form::Literal
            } else {
                Form::Shared
            };
            let mut rewriter = Subst {
                active,
                form,
                state,
            };
            rewrite_exprs::rewrite_non_projection_clause(other, &mut rewriter)
        }
    }
}

impl<'a> Subst<'a> {
    /// The shared-value form over `active` — every non-`MATCH` position.
    fn shared(active: &'a HashMap<SmallName, ConstBinding>, state: &'a mut SubstState) -> Self {
        Self {
            active,
            form: Form::Shared,
            state,
        }
    }

    /// Guard and substitute the projection list and optional `GROUP BY` keys of a
    /// `WITH` or `RETURN` clause. Declines on projection wildcards (`*`) or any
    /// unaliased item referencing an active variable (preserving output column
    /// names).
    fn projection(&mut self, items: &mut [Projection], group_by: &mut Option<Vec<Expr>>) -> bool {
        if items.iter().any(|item| matches!(item.expr, Expr::Star))
            || items
                .iter()
                .any(|item| item.alias.is_none() && expr_mentions_active(&item.expr, self.active))
        {
            return false;
        }
        items
            .iter_mut()
            .all(|item| self.expr_in_place(&mut item.expr))
            && group_by
                .as_deref_mut()
                .is_none_or(|keys| self.expr_slice(keys))
    }

    fn expr_in_place(&mut self, expr: &mut Expr) -> bool {
        let Some(next) = self.expr(expr) else {
            return false;
        };
        *expr = next;
        true
    }

    fn opt_expr(&mut self, expr: &mut Option<Expr>) -> bool {
        rewrite_exprs::rewrite_opt_expr(expr, &mut |e| self.expr_in_place(e))
    }

    fn expr_slice(&mut self, exprs: &mut [Expr]) -> bool {
        rewrite_exprs::rewrite_expr_slice(exprs, &mut |e| self.expr_in_place(e))
    }

    fn path_clone(&mut self, path: &PathPattern) -> Option<PathPattern> {
        if self.pattern_binds_conflict(path) {
            return None;
        }
        let mut cloned = path.clone();
        rewrite_exprs::rewrite_pattern_exprs(&mut cloned, &mut |e| self.expr_in_place(e))
            .then_some(cloned)
    }

    /// Scope-respecting expression substitution. Delegates identifier-binding and
    /// ordinary expression variants to [`relate_ir::try_map_scope_children`] so
    /// bound-identifier classification lives in one place in `relate-ir`.
    fn expr(&mut self, expr: &Expr) -> Option<Expr> {
        if self.active.is_empty() {
            return Some(expr.clone());
        }
        match expr {
            Expr::Variable(name) => match self.active.get(name) {
                Some(binding) => self.state.record(name, binding, self.form),
                None => Some(expr.clone()),
            },
            Expr::MapProjection { expr, items } => {
                let expr = Box::new(self.expr(expr)?);
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        MapProjectionItem::KeyValue { key, value } => {
                            out.push(MapProjectionItem::KeyValue {
                                key: key.clone(),
                                value: self.expr(value)?,
                            });
                        }
                        MapProjectionItem::Variable { name } => match self.active.get(name) {
                            Some(binding) => out.push(MapProjectionItem::KeyValue {
                                key: name.clone(),
                                value: self.state.record(name, binding, self.form)?,
                            }),
                            None => out.push(MapProjectionItem::Variable { name: name.clone() }),
                        },
                        MapProjectionItem::Property { .. } | MapProjectionItem::AllProperties => {
                            out.push(item.clone());
                        }
                    }
                }
                Some(Expr::MapProjection { expr, items: out })
            }
            Expr::PatternPred { path } => Some(Expr::PatternPred {
                path: self.path_clone(path)?,
            }),
            Expr::ShortestPath { all, path } => Some(Expr::ShortestPath {
                all: *all,
                path: self.path_clone(path)?,
            }),
            Expr::ExistsSubquery { query, .. }
            | Expr::CountSubquery { query, .. }
            | Expr::CollectSubquery { query, .. } => {
                if subquery_mentions_active_or_star(query, self.active) {
                    return None;
                }
                Some(expr.clone())
            }
            other => {
                debug_assert!(
                    !other.is_scope_bearing(),
                    "unhandled scope-bearing variant in const_with::Subst::expr: {other:?}"
                );
                relate_ir::try_map_scope_children(other, &mut |child, scope| {
                    match scope {
                        ChildScope::Enclosing => self.expr(child),
                        ChildScope::Element(bound) => {
                            // A lambda body runs once per element: structured
                            // constants enter it as their shared value.
                            let inner = without_bindings(self.active, &bound);
                            Subst::shared(&inner, &mut *self.state).expr(child)
                        }
                    }
                    .ok_or(())
                })
                .ok()
            }
        }
    }
}

fn without_bindings<'a>(
    active: &HashMap<SmallName, ConstBinding>,
    bound: impl IntoIterator<Item = &'a SmallName>,
) -> HashMap<SmallName, ConstBinding> {
    let mut inner = active.clone();
    for name in bound {
        inner.remove(name);
    }
    inner
}

fn expr_mentions_active(expr: &Expr, active: &HashMap<SmallName, ConstBinding>) -> bool {
    !relate_ir::all_vars_satisfy(expr, |var| !active.keys().any(|key| key == var))
}

fn subquery_mentions_active_or_star(
    query: &Query,
    active: &HashMap<SmallName, ConstBinding>,
) -> bool {
    // The star half rides the one walk-and-accumulate boolean over query
    // expressions; the variable half rides the IR's one outer-variables
    // policy — never a hand-rolled accumulator over the walk.
    crate::plan::query_any_expr(query, &mut |expr| matches!(expr, Expr::Star)) || {
        let mut vars = BTreeSet::new();
        relate_ir::exists_outer_vars(query, &mut vars);
        vars.iter().any(|var| active.contains_key(var))
    }
}

#[cfg(test)]
#[path = "const_with_tests.rs"]
mod tests;
