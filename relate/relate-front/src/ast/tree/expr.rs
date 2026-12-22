//! The expression core of the whole-tree walker family, split from
//! `tree.rs` the way `mod clause` splits the clause descent (the
//! LABS-311 size gate): the projection-slot enumeration, the
//! paren/property recognizers, and the pre-order expression walker
//! ([`walk_expr_at`]) with its closure-shaped entries ([`walk_expr`],
//! [`walk_expr_with`]) and find-and-check folds
//! ([`expr_contains`]/[`try_expr_contains`]) — the ADR-0257
//! expression-depth cap fires structurally inside [`walk_expr_at`].

use relate_core::DynamicNameToken;
use relate_error::EngineError;
use relate_names::SmallName;
use relate_parser::{Clause, Expr, ExprEdge, ExprKind};

use super::{
    enter_substatement, nesting_depth_error, walk_label_expr_tree, walk_path_exprs_tree,
    ClauseExprPosition, Depths, ExprChildFilter, ExprVisit, LabelSite, SubqueryDescent, TreeWalk,
};
use crate::ast::{stmt_ref::StmtRef, MAX_NESTING_DEPTH};

/// A projection's expression slot, by evaluation position: the projection
/// items evaluate against the clause's input; `ORDER BY`, `SKIP` and
/// `LIMIT` against the projection view.
pub(super) enum ProjectionSlot<'a> {
    Item(&'a Expr),
    Tail(&'a Expr),
}

/// The one enumeration of a projection's expression slots — star-filtered
/// items, `ORDER BY`, `SKIP`, `LIMIT` — beside their evaluation position.
/// Both the whole-tree projection walk and the positional consumer read it,
/// so a new projection slot is added here once.
pub(super) fn for_each_projection_slot<'a>(
    items: &'a [relate_parser::ReturnItem],
    group_by: Option<&'a relate_parser::GroupBySpec>,
    order_by: &'a [relate_parser::OrderByItem],
    skip: Option<&'a Expr>,
    limit: Option<&'a Expr>,
    on_slot: &mut impl FnMut(ProjectionSlot<'a>) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    for item in items {
        if !item.all {
            on_slot(ProjectionSlot::Item(&item.expr))?;
        }
    }
    // `GROUP BY` keys reference the projection's own aliases, so they join
    // the tail slots; `GROUP BY ALL` / `GROUP BY ()` carry no expression.
    if let Some(relate_parser::GroupBySpec::Keys(keys)) = group_by {
        for key in keys {
            on_slot(ProjectionSlot::Tail(key))?;
        }
    }
    for ob in order_by {
        on_slot(ProjectionSlot::Tail(&ob.expr))?;
    }
    for bound in [skip, limit].into_iter().flatten() {
        on_slot(ProjectionSlot::Tail(bound))?;
    }
    Ok(())
}

/// [`for_each_projection_slot`]'s positional form over a projection's own
/// fields — the one enumeration of a projection's expression slots
/// (star-filtered items, `GROUP BY` keys, `ORDER BY`, `SKIP`, `LIMIT`)
/// with each slot's evaluation position, so a scope-aware consumer that
/// does not hold a whole `WithClause` (the ordered walk's projection
/// step, over a `WITH` or a `RETURN` alike) checks each slot against the
/// scope that position reads. The `WHERE` stays the caller's — the one
/// WITH-only tail slot.
pub(crate) fn walk_projection_expr_positions(
    items: &[relate_parser::ReturnItem],
    group_by: Option<&relate_parser::GroupBySpec>,
    order_by: &[relate_parser::OrderByItem],
    skip: Option<&Expr>,
    limit: Option<&Expr>,
    visit: &mut impl FnMut(&Expr, ClauseExprPosition) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    for_each_projection_slot(
        items,
        group_by,
        order_by,
        skip,
        limit,
        &mut |slot| match slot {
            ProjectionSlot::Item(expr) => visit(expr, ClauseExprPosition::Input),
            ProjectionSlot::Tail(expr) => visit(expr, ClauseExprPosition::View),
        },
    )
}

/// Strip wrapping parentheses.
pub(crate) fn unparen(expr: &Expr) -> &Expr {
    expr.unparen()
}

/// Flatten a left-recursive chain of binary expressions matching `op`,
/// reading through [`unparen`] at every step so `(a AND b)` splits like
/// `a AND b` and non-matching connectives stay whole.
pub(crate) fn flatten_binary<'a>(expr: &'a Expr, op: &str, out: &mut Vec<&'a Expr>) {
    let expr = unparen(expr);
    if let ExprKind::Binary(b) = &expr.kind {
        if b.op == op {
            flatten_binary(&b.left, op, out);
            flatten_binary(&b.right, op, out);
            return;
        }
    }
    out.push(expr);
}

/// The `v.key` static property access — a property of a variable by a
/// static name, never a dynamic `n[expr]` bracket access. The one
/// recognizer for the parser AST, beside [`unparen`], owning the whole
/// paren-transparency policy (LABS-1615/1616): the expression is read
/// through [`unparen`] at entry — outer wrappers and the property's base
/// alike — the same depth the lowering unwraps, so `(n.p1)` and `(n).p1`
/// are the same access and no call site can opt out by omission. The
/// naming rule's canonical arm (matching the IR's `var_prop`/
/// `canonical_name` vocabulary) and the search filter's property
/// predicates read it.
pub(crate) fn var_property(e: &Expr) -> Option<(&SmallName, &SmallName)> {
    let ExprKind::Property(pa) = &unparen(e).kind else {
        return None;
    };
    let property = pa.static_property()?;
    match &unparen(&pa.expr).kind {
        ExprKind::Variable(v) => Some((v, property)),
        _ => None,
    }
}

/// Arguments of `e` when it is a function call whose name matches one of
/// `names` ASCII case-insensitively.
pub(crate) fn call_named<'a>(e: &'a Expr, names: &[&str]) -> Option<&'a [Expr]> {
    match &e.kind {
        ExprKind::FunctionCall(fc) => fc
            .name
            .with_str(|name| names.iter().any(|&n| name.eq_ignore_ascii_case(n)))
            .then_some(fc.args.as_slice()),
        _ => None,
    }
}

/// The one expression-walker core: a pre-order walk where `walk.expr` runs
/// on every node before its children and an `Err` stops the walk.
/// `walk.descend` selects between the two historical walkers that each
/// re-encoded this same child-descent boilerplate:
///
/// - [`SubqueryDescent::Enter`] (under `walk_statement_tree`): the
///   whole-tree walker. Subquery expressions (`EXISTS`/`COUNT`/`COLLECT
///   { ... }`) recurse into their nested statement so statement-level
///   visitors see those bodies too, and the walk descends into the
///   patterns of pattern comprehensions, pattern predicates and
///   `shortestPath()` (via [`walk_path_exprs_tree`]), so subquery
///   statements and rule violations cannot hide inside a pattern embedded
///   in an expression.
///
/// - [`SubqueryDescent::Opaque`] (via [`walk_expr`]): the dialect-family
///   walker the find-and-check validators build on. It descends into every
///   *expression* child — including CASE, comprehension, reduce, quantifier
///   and map-projection bodies — but never into a subquery expression's
///   nested `Statement` or a pattern-bearing leaf: those validators treat
///   `EXISTS/COUNT/COLLECT { ... }` as opaque leaves (a validator that must
///   look inside a subquery, like the dialect gates in [`crate::validate::dialect`],
///   runs on every nested statement through the whole-tree walk instead).
///
/// Either way, every expression node along the walk counts one level of
/// expression nesting against [`MAX_NESTING_DEPTH`]: the parser's postfix
/// loop builds `.key` property chains, subscripts and map projections
/// *iteratively*, so its own depth counter never sees them — without this
/// accounting `lower_expr` recursed one native frame per hop and an
/// over-cap chain overflowed the stack (a 16000-hop property chain
/// SIGABRT'd on an 8 MiB release stack). The count starts at 0 for each
/// clause-level expression of a top-level statement, continues into
/// expression-embedded patterns and dynamic-label expressions (which
/// lowering inlines), and — in `Enter` mode — is *carried* into
/// expression-embedded subquery bodies: `lower_expr` lowers an
/// `EXISTS`/`COUNT`/`COLLECT { ... }` body from inside its own recursion,
/// so the body's expressions consume native frames on top of the enclosing
/// expression's — resetting the count there let statement depth and
/// per-statement expression depth multiply past the stack budget (see
/// `walk_statement_tree_at`). `Opaque` walks start the count at 0 too,
/// which keeps every consumer's own recursion bounded by the same cap.
pub(super) fn walk_expr_at(
    expr: &Expr,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    if depths.expr > MAX_NESTING_DEPTH {
        return Err(nesting_depth_error());
    }
    (walk.expr)(expr)?;
    // One pass over the parser's edge table (`Expr::try_for_each_edge`),
    // which yields edges in the documented visit order: patterns and
    // subquery statements before the expression children, a label
    // expression after them. A new pattern- or subquery-bearing variant
    // cannot be dropped here.
    let enters = walk.descend == SubqueryDescent::Enter;
    expr.try_for_each_edge(|edge| match edge {
        ExprEdge::Expr(child) => walk_expr_child(expr, child, depths.deeper_expr(), walk),
        // The one descent-policy gate: an `Opaque` walk treats every
        // structural edge (pattern, label expression, subquery) as a leaf.
        _ if !enters => Ok(()),
        ExprEdge::Pattern(pattern) => walk_path_exprs_tree(pattern, depths.deeper_expr(), walk),
        // A label predicate: the operand is evaluated per row, never
        // type-checked at compile time (Neo4j's `TypeError`).
        ExprEdge::Label(label) => {
            walk_label_expr_tree(label, depths.deeper_expr(), walk, LabelSite::Predicate)
        }
        // Expression-embedded subquery: lowering lowers the body from
        // inside `lower_expr`'s recursion, so the body's expressions sit
        // one past this node's depth on the same native stack -- carry
        // the count across the statement boundary instead of resetting.
        ExprEdge::Subquery(statement) => {
            enter_substatement(walk, StmtRef::Real(statement), depths.deeper_subquery())
        }
    })
}

/// Recurse from `parent` into its expression child `child` when the walk's
/// [`ExprChildFilter`] admits the edge; otherwise the child's whole subtree
/// is skipped (but the walk continues with the parent's remaining
/// children). Only expression→expression edges are filtered; the structural
/// descents (patterns, label expressions, nested statements) are not.
fn walk_expr_child(
    parent: &Expr,
    child: &Expr,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    if (walk.enter_expr_child)(parent, child) {
        walk_expr_at(child, depths, walk)?;
    }
    Ok(())
}

/// The boolean-position vocabulary (the operator spellings, the slot
/// kinds, the one slot enumeration) lives in its own sibling module,
/// [`super::boolean_slot`], beside the walkers.
/// Generic expression walker: one pre-order traversal of an expression tree,
/// replacing the family of near-identical hand-rolled recursions that each
/// re-encoded the same child-descent boilerplate. `visit` runs on every node
/// before its children; an `Err` stops the walk and propagates (early exit).
///
/// It descends into every *expression* child — including CASE, comprehension,
/// reduce, quantifier and map-projection bodies — but never into a subquery
/// expression's nested `Statement`: the find-and-check validators built on it
/// treat `EXISTS/COUNT/COLLECT { ... }` as opaque leaves. A validator that
/// must look inside a subquery (like the dialect gates in [`crate::validate::dialect`])
/// runs on every nested statement through `walk_statement_tree` instead, or
/// keeps a bespoke traversal; a validator that must deliberately *not*
/// descend into a scope-introducing construct rides [`walk_expr_with`] with
/// an edge filter matching its historical reach, or keeps its own traversal.
/// Expression nesting is capped at [`MAX_NESTING_DEPTH`] from the root `expr`
/// (see [`walk_expr_at`]), so the walk's own recursion stays bounded.
pub(crate) fn walk_expr<F>(expr: &Expr, visit: &mut F) -> Result<(), EngineError>
where
    F: FnMut(&Expr) -> Result<(), EngineError>,
{
    walk_expr_with(expr, visit, |_, _| true, SubqueryDescent::Opaque)
}

/// The one VALUE-definition expression traversal, the depth-carrying form
/// the statement-tree walk rides: every binding's expression, clause by
/// clause, through [`walk_expr_at`] — the binding/expression nesting and
/// the walk live once, each whole-tree pass supplying only its per-node
/// visit.
pub(super) fn walk_value_def_exprs_at<'a>(
    value_defs: impl IntoIterator<Item = &'a relate_parser::ValueClause>,
    depths: Depths,
    walk: &mut TreeWalk<'_, '_>,
) -> Result<(), EngineError> {
    for vc in value_defs {
        for binding in &vc.bindings {
            walk_expr_at(&binding.expr, depths, walk)?;
        }
    }
    Ok(())
}

/// The one VALUE-definition expression traversal for the find-and-check
/// passes: every binding's expression, clause by clause, with
/// [`walk_expr`]'s opaque-subquery semantics — the per-expression
/// adapter over [`walk_value_def_exprs_at`] (the same nesting, the
/// plain-callback walk), so the value-def static passes supply only
/// their per-expression check.
pub(crate) fn walk_value_def_exprs<'a>(
    value_defs: impl IntoIterator<Item = &'a relate_parser::ValueClause>,
    check: &mut impl FnMut(&Expr) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    let enter_all = |_: &Expr, _: &Expr| true;
    with_expr_only(check, &enter_all, SubqueryDescent::Opaque, |walk| {
        walk_value_def_exprs_at(value_defs, Depths::ZERO, walk)
    })
}

/// The expression-only walk's one scaffold: the statement, clause and
/// dynamic-operand callbacks discarded, every expression child entered
/// through `enter_child`, `descend` selecting the subquery reach — the
/// three no-op callbacks spelled once for both plain-callback entries
/// ([`walk_expr_with`], [`walk_value_def_exprs`]), `run` receiving the
/// assembled walk (the runner confines the callbacks' borrows to this
/// body, so a change to the walk's callback set lands here, not per
/// entry).
fn with_expr_only<R>(
    expr: &mut ExprVisit<'_>,
    enter_child: &ExprChildFilter<'_>,
    descend: SubqueryDescent,
    run: impl FnOnce(&mut TreeWalk<'_, '_>) -> Result<R, EngineError>,
) -> Result<R, EngineError> {
    let mut skip_stmt = |_: StmtRef<'_>| Ok(());
    let mut skip_clause = |_: &Clause| Ok(());
    let mut skip_operand = |_: &Expr, _: DynamicNameToken| Ok(());
    let mut walk = TreeWalk {
        stmt: &mut skip_stmt,
        clause: &mut skip_clause,
        expr,
        operand: &mut skip_operand,
        descend,
        enter_expr_child: enter_child,
    };
    run(&mut walk)
}

/// Whether any node of `expr` satisfies `admit`, searching the edges
/// `enter_child` allows. The one find-in-expression scaffolding (the visited
/// flag, the depth-cap invariant) every `contains_*` predicate rides.
///
/// The walk's only failure is the [`MAX_NESTING_DEPTH`] cap, and every call
/// site runs inside `validate_statement_tree`, whose first pass
/// ([`validate_nesting_depth`](crate::validate::validate_nesting_depth)) has
/// already rejected an over-deep statement — so the error is an invariant
/// violation here, not a policy question. It panics with that invariant
/// rather than returning an answer the walk never computed (a silent `true`
/// would make `contains_aggregation` claim an aggregate it did not see).
pub(crate) fn expr_contains(
    expr: &Expr,
    enter_child: impl Fn(&Expr, &Expr) -> bool,
    admit: impl Fn(&Expr) -> bool,
    descend: SubqueryDescent,
) -> bool {
    try_expr_contains(expr, enter_child, admit, descend)
        .expect("the depth cap is rejected before validation")
}

/// [`expr_contains`]'s call-shaped specialization: whether `expr`
/// contains a function call whose name satisfies `name`, through every
/// child edge. The two policies are the caller's parameters — whether
/// nested subquery bodies are entered and the names its rule rejects — so
/// a consumer states its own policy instead of inheriting another
/// module's (the aggregation argument rule, the CALL subquery's
/// `DISJOINT BY` rule and the preview-gate deferral each spell theirs at
/// their site).
pub(crate) fn contains_call_matching(
    expr: &Expr,
    name: impl Fn(&str) -> bool,
    descend: SubqueryDescent,
) -> bool {
    expr_contains(
        expr,
        |_, _| true,
        |node| matches!(&node.kind, ExprKind::FunctionCall(fc) if fc.name.with_str(&name)),
        descend,
    )
}

/// [`expr_contains`] for a caller that still propagates the depth-cap error:
/// a public validator entry point not guaranteed to run after
/// [`validate_nesting_depth`](crate::validate::validate_nesting_depth). The
/// same visited-flag scaffolding, one home.
pub(crate) fn try_expr_contains(
    expr: &Expr,
    enter_child: impl Fn(&Expr, &Expr) -> bool,
    admit: impl Fn(&Expr) -> bool,
    descend: SubqueryDescent,
) -> Result<bool, EngineError> {
    let mut found = false;
    let mut visit = |node: &Expr| {
        if admit(node) {
            found = true;
        }
        Ok(())
    };
    walk_expr_with(expr, &mut visit, enter_child, descend)?;
    Ok(found)
}

/// [`walk_expr`] with an [`ExprChildFilter`]: the walk recurses from an
/// expression node into one of its expression children only when
/// `enter_child(parent, child)` returns true, so a find-and-check validator
/// whose historical hand-rolled recursion stopped at specific node
/// boundaries (a dynamic property key, a scope-introducing comprehension, a
/// function's non-expression argument, …) can ride the shared self-capping
/// walker while visiting exactly the node set its predecessor did. The root
/// `expr` is always visited; everything else is unchanged from
/// [`walk_expr`] (pre-order, early exit on `Err`, opaque subqueries,
/// [`MAX_NESTING_DEPTH`] cap).
pub(crate) fn walk_expr_with<F, G>(
    expr: &Expr,
    visit: &mut F,
    enter_child: G,
    descend: SubqueryDescent,
) -> Result<(), EngineError>
where
    F: FnMut(&Expr) -> Result<(), EngineError>,
    G: Fn(&Expr, &Expr) -> bool,
{
    with_expr_only(visit, &enter_child, descend, |walk| {
        walk_expr_at(expr, Depths::ZERO, walk)
    })
}
