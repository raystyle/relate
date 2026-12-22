//! Aggregation semantics: nested aggregation, non-constant arguments,
//! single-input aggregate arity (LABS-276), grouping-key ambiguity in
//! mixed expressions, ORDER BY aggregation rules, and aggregation in the
//! expression positions that cannot aggregate.
//!
//! The family is split by concern:
//!
//! - [`order_by`]: ORDER BY aggregation rules
//!   ([`validate_order_by_aggregation`]).
//! - [`non_aggregating`]: aggregation rejected in the non-aggregating
//!   positions — comprehension projections/filters, quantifier predicates,
//!   `reduce()` steps, `UNWIND` sources and `WHEN` predicates
//!   ([`validate_expression_slots`] /
//!   [`validate_clause_slots`]).
//! - [`ambiguity`]: RETURN/WITH grouping-key ambiguity in mixed expressions
//!   (`ambiguous_aggregation_at` and the shared grouping-key variable set).
//! - [`nesting`]: the nested-aggregation rule — no aggregating call
//!   inside another's arguments, through any wrapper or `CASE` arm, in
//!   any projection clause of any statement body.
//! - [`group_by`]: explicit `GROUP BY` grouping-key extraction and
//!   projection-alias validation ([`grouping_key_exprs`],
//!   [`check_grouping_element_aliases`]).
//!
//! This root holds the scope-tracking driver
//! ([`validate_aggregation_semantics`]), the root-level per-call checks
//! (non-constant arguments and aggregate arity on the shared
//! [`check_agg_calls_with`] scaffold, which rides the walker's full
//! reach), and the shared expression helpers the concerns build on.

use crate::ast::stmt_ref::StmtRef;
use crate::ident_hash::IdentHashSet;
use relate_names::SmallName;

use relate_error::{EngineError, ErrorKind};
use relate_ir::AggregateArity;
use relate_parser::{
    Clause, Expr, ExprKind, FunctionCallExpr, GroupBySpec, OrderByItem, ReturnItem, Statement,
};

use crate::agg::contains_aggregation_anywhere;
use crate::ast::collect::lexical_identity_excluded;
use crate::ast::naming::effective_expr;
use crate::ast::tree::{
    contains_call_matching, unparen, walk_expr_with, walk_statement_tree, SubqueryDescent,
};

mod ambiguity;
mod group_by;
mod nesting;
mod non_aggregating;
mod order_by;

use self::ambiguity::{ambiguous_aggregation_at, GroupingKeys};
pub(crate) use self::group_by::{alias_shadows_its_own_base, is_aliased, non_aggregating_items};
use self::group_by::{check_grouping_element_aliases, grouping_key_exprs};
use self::nesting::check_nested_aggregation_in_items;

pub use self::non_aggregating::{validate_clause_slots, validate_expression_slots};
pub use self::order_by::validate_order_by_aggregation;

/// Check if a function name is an aggregation function.
fn is_aggregation_fn(name: &str) -> bool {
    crate::agg::is_aggregate_name(name)
}

/// Check if an expression is a direct aggregation call (not nested inside another expression).
fn is_direct_aggregation(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::CountStar => true,
        ExprKind::FunctionCall(fc) => fc.name.with_str(is_aggregation_fn),
        _ => false,
    }
}

use crate::agg::agg_transparent_enter_child as agg_enter_child;

/// The one per-aggregation-call guard scaffold (F-4-5/F-4-6/F-4-8): at an
/// aggregating function call (a node of the shared walker's visit, the
/// walker owning the recursion), `pred` judges the call itself — its
/// error propagates. The walk is the walker's full reach
/// ([`walk_expr`]'s descent), so an aggregating call a scalar wrapper
/// hides (`size(collect(sum(x)))`) is judged too.
fn check_agg_calls_with(
    expr: &Expr,
    mut pred: impl FnMut(&FunctionCallExpr) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    let mut visit = |node: &Expr| {
        if let ExprKind::FunctionCall(fc) = &node.kind {
            if fc.name.with_str(is_aggregation_fn) {
                pred(fc).map_err(|error| error.located(node.span))?;
            }
        }
        Ok(())
    };
    walk_expr_with(expr, &mut visit, |_, _| true, SubqueryDescent::Opaque)
}

/// The per-argument adapter of [`check_agg_calls_with`]: every argument
/// of an aggregating call must fail `pred` — one that satisfies it
/// raises the `kind`/`msg` semantic error.
fn check_agg_args_with(
    expr: &Expr,
    pred: impl Fn(&Expr) -> bool,
    kind: ErrorKind,
    msg: &str,
) -> Result<(), EngineError> {
    check_agg_calls_with(expr, |fc| {
        if fc.args.iter().any(&pred) {
            Err(EngineError::semantic(kind, msg.to_string()))
        } else {
            Ok(())
        }
    })
}

/// Check for non-constant expressions inside aggregation function args.
/// e.g., count(rand()) should raise NonConstantExpression. Walks the full
/// reach so an aggregate a scalar wrapper hides (`coalesce(count(rand()), 0)`)
/// is judged too.
fn check_non_constant_in_aggregation(expr: &Expr) -> Result<(), EngineError> {
    check_agg_args_with(
        expr,
        contains_aggregate_nondeterministic_call,
        ErrorKind::NonConstantExpression,
        "non-constant expression used inside aggregation",
    )
}

/// Whether the position being checked types an aggregating call's
/// return (`static_result::aggregate_return`) or leaves every
/// aggregate-bearing operand to the aggregation-placement rules that own
/// it. The reference engine (2026.10.2, probed 2026-12-05) types a
/// projection item's boolean operands — `RETURN count(*) OR true` is the
/// compile-time mismatch — while every predicate slot and every
/// non-projection expression answers the aggregation-placement error
/// first (`WHERE count(*) OR true`, `SET n.x = count(*) OR true`); the
/// env-less battery is position-blind, so it always defers, and the
/// scope-ordered pass constructs the one typed position it can name (a
/// projection item) at its visitor method — the position lives there,
/// and travels to the boolean-position slot rejections and the
/// arithmetic operand rule.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AggregateOperands {
    /// A projection item's expression: an aggregating call's return is
    /// typed like any other derived type.
    Typed,
    /// A position the aggregation-placement rules answer first: an
    /// aggregate anywhere in the operand defers to them.
    PlacementsOwn,
}

impl AggregateOperands {
    /// Whether this position defers `expr` to the aggregation-placement
    /// rules: an aggregate anywhere in it, in a position they own; never
    /// in a projection item, which types its aggregates.
    pub(super) fn defers_to_placements(self, expr: &Expr) -> bool {
        match self {
            Self::Typed => false,
            Self::PlacementsOwn => contains_aggregation_anywhere(expr),
        }
    }
}

/// The aggregate contract's arity rejection: kind and sentence both come
/// from the one `relate-ir` contract (ADR-0217, ADR-0225), with the
/// call's own spelling of the name.
fn aggregate_arity_rejection(arity: AggregateArity, call: &FunctionCallExpr) -> EngineError {
    let got = call.args.len();
    EngineError::semantic(
        arity.error_kind(),
        call.name.with_str(|name| arity.clause(name, got)),
    )
}

/// Check the arity of every aggregation call (LABS-276, REL8-2914): an
/// aggregate whose argument count its kind's arity contract refuses —
/// any single-input aggregate off its one argument, a percentile off its
/// pair — is a semantic arity error (Neo4j 42I13 shape: it names the
/// function and its signature) instead of silently aggregating the
/// constant 1 per row. Rides the shared [`check_agg_calls_with`] scaffold
/// at the walker's full reach, so a
/// malformed aggregate rejects wherever it sits — under `CASE`, a call
/// argument — and the rejection precedes every boolean-position or binding read of the
/// operand, including the positions an absorbing-constant fold
/// short-circuits past the eval-site check (ADR-0225). Membership,
/// required count, and rejection text all come from the one `relate-ir`
/// contract (ADR-0217); `count` stays out (the parser's keyword path
/// already guarantees its arity).
fn check_aggregate_arity(expr: &Expr) -> Result<(), EngineError> {
    check_agg_calls_with(expr, |fc| {
        match crate::agg::misshapen_aggregate(fc).map(|kind| kind.arity()) {
            Some(arity) => Err(aggregate_arity_rejection(arity, fc)),
            None => Ok(()),
        }
    })
}

/// The RETURN/WITH arity driver (LABS-276): the item expressions, the
/// clause's grouping-key expressions (explicit GROUP BY keys when
/// present, the inferred non-aggregating items otherwise — both already
/// computed by the caller for the item checks), and the ORDER BY
/// expressions of one projection clause all pass through
/// [`check_aggregate_arity`].
fn check_clause_aggregate_arity(
    items: &[ReturnItem],
    key_exprs: &[&Expr],
    order_by: &[OrderByItem],
) -> Result<(), EngineError> {
    items
        .iter()
        .map(|item| &item.expr)
        .chain(key_exprs.iter().copied())
        .chain(order_by.iter().map(|ob| &ob.expr))
        .try_for_each(check_aggregate_arity)
}

/// The aggregate-argument nondeterminism probe — this module's
/// specialization of the shared find-walk
/// ([`crate::ast::tree::contains_call_matching`]): the walker's full reach, nested
/// subquery bodies included (a nondeterministic call hidden under `CASE`, a
/// list or map literal, a comprehension, a subscript, a map projection or an
/// `EXISTS { }` body is as rejected as a bare one), over core's aggregate-argument pair
/// ([`is_aggregate_nondeterministic`](relate_core::is_aggregate_nondeterministic)
/// — the reference engine's `rand`/`randomUUID` pair, probed live
/// 2026-12-03: its `count(timestamp())` and `count(uuid())` answer 1, so
/// the pair stays narrower than the statement-volatile row). Rides the
/// one `expr_contains` scaffolding — the visited-flag find-walk and the
/// depth-cap invariant are the walker's, never spelled here.
fn contains_aggregate_nondeterministic_call(expr: &Expr) -> bool {
    contains_call_matching(
        expr,
        relate_core::is_aggregate_nondeterministic,
        SubqueryDescent::Enter,
    )
}

/// The variables the non-aggregation parts of an expression read — those
/// outside aggregation function calls — in text order, each with where it was
/// read (ADR-0867): the one walk both the grouping-key coverage check and the
/// located ambiguity rejection consume. Rides the shared walker: an
/// aggregating call's whole subtree is skipped (its arguments are aggregation
/// inputs), a non-aggregating call's arguments are walked, and a subscript
/// contributes its postfix base and static index but not its slice bounds.
fn non_agg_variable_refs(expr: &Expr) -> Vec<(SmallName, Option<relate_model::Span>)> {
    let mut refs = Vec::new();
    let mut visit = |node: &Expr| {
        if let ExprKind::Variable(v) = &node.kind {
            refs.push((v.clone(), node.span));
        }
        Ok(())
    };
    // Deltas over [`agg_enter_child`] (the fn doc above gives the
    // semantics of each).
    let enter_child = |parent: &Expr, child: &Expr| match &parent.kind {
        ExprKind::FunctionCall(fc) => {
            !fc.name.with_str(is_aggregation_fn) && !lexical_identity_excluded(parent, child)
        }
        ExprKind::Subscript(s) => {
            std::ptr::eq(child, &s.expr) || s.kind.index().is_some_and(|i| std::ptr::eq(child, i))
        }
        _ => agg_enter_child(parent, child),
    };
    // Infallible for the same reason as `contains_non_deterministic`.
    let result = walk_expr_with(expr, &mut visit, enter_child, SubqueryDescent::Opaque);
    debug_assert!(
        result.is_ok(),
        "non_agg_variable_refs walked a tree that already passed the depth cap"
    );
    refs
}

/// The one "is this expression verbatim one of the clause's projected
/// items" predicate. The ORDER BY restated-projection exemptions
/// (`RETURN DISTINCT length(p) ORDER BY length(p)`, ReturnOrderBy6 [5]'s
/// `ORDER BY me.age + you.age + count(*)` beside that item) and the
/// grouping-key ambiguity check all decide this same fact, so they ask it
/// here instead of re-spelling the comparison.
///
/// Redundant parens are transparent on both sides, through the one
/// paren-transparency home ([`effective_expr`], LABS-1615/1616): the
/// projection item `(n.p1)` and the restatement `n.p1` are the same
/// column, exactly as Neo4j's paren-free AST sees them — and no paren
/// spelling invents or loses a column.
///
/// The `RETURN *` / `WITH *` (and the `ALL` spelling) item projects the
/// incoming scope rather than an expression — its `ExprKind::Star` is a
/// marker, never a value being compared — so it never answers the item
/// question. Deciding that here keeps every caller star-agnostic.
fn is_projected_item(items: &[ReturnItem], expr: &Expr) -> bool {
    let expr = unparen(expr);
    items
        .iter()
        .any(|item| !item.all && effective_expr(item) == expr)
}

/// The one construction of the grouping-key ambiguity rejection: the
/// projection-item check and the WITH ORDER BY check judge the same
/// policy on different expression sets, so the error they raise is
/// built once (LABS-295: two inline copies spelled the clause
/// independently).
fn ambiguous_aggregation_error(at: Option<relate_model::Span>) -> EngineError {
    EngineError::semantic(
        ErrorKind::AmbiguousAggregationExpression,
        "expression contains both aggregation and non-grouped variables".to_string(),
    )
    .located(at)
}

/// The per-item checks RETURN and WITH share (F-1-9): nested aggregation,
/// non-constant aggregation arguments, and grouping-key ambiguity in
/// mixed expressions.
fn check_projection_items(
    items: &[ReturnItem],
    grouping_key_exprs: &[&Expr],
    value_consts: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    let keys = GroupingKeys::new(grouping_key_exprs).with_aliases(value_consts.iter().cloned());
    for item in items {
        check_nested_aggregation_in_items(std::slice::from_ref(item))?;
        check_non_constant_in_aggregation(&item.expr)?;

        if let Some(at) = ambiguous_aggregation_at(&item.expr, &keys) {
            return Err(ambiguous_aggregation_error(at));
        }
    }
    Ok(())
}

/// A projection clause (`RETURN`/`WITH`) as one value: the parts every
/// projection check consumes. The one extraction — the scope driver and
/// the ORDER BY battery both consume it (AGENTS.md
/// one-canonical-helper-per-policy).
struct ProjectionParts<'a> {
    items: &'a [ReturnItem],
    group_by: Option<&'a GroupBySpec>,
    order_by: &'a [OrderByItem],
    /// The WITH clause's `WHERE` subclause (a RETURN has none): a DISTINCT
    /// or aggregating WITH re-evaluates it over the projected row
    /// ([`order_by::check_projection_subclauses`]).
    where_expr: Option<&'a Expr>,
    distinct: bool,
}

/// The projection parts of a clause, or `None` for a non-projection clause.
fn projection_parts(clause: &Clause) -> Option<ProjectionParts<'_>> {
    match clause {
        Clause::Return(rc) => Some(ProjectionParts {
            items: &rc.items,
            group_by: rc.group_by.as_ref(),
            order_by: &rc.order_by,
            where_expr: None,
            distinct: rc.distinct,
        }),
        Clause::With(wc) => Some(ProjectionParts {
            items: &wc.items,
            group_by: wc.group_by.as_ref(),
            order_by: &wc.order_by,
            where_expr: wc.where_expr.as_ref(),
            distinct: wc.distinct,
        }),
        _ => None,
    }
}

/// Validate aggregation semantics across RETURN and WITH clauses.
/// Checks for:
/// - Nested aggregation (count(count(*)))
/// - Non-constant expressions in aggregation (count(rand()))
/// - Ambiguous aggregation expressions (non-grouped variables mixed with aggregation)
/// - Aggregation in ORDER BY when clause has no aggregation is owned by
///   the battery's validate_order_by_aggregation, which runs before this
///   validator (one owner for that policy)
/// - Undefined variables in ORDER BY aggregation expressions
/// - Scope-free projection checks in the statement bodies the clause loop
///   cannot see — explicit `GROUP BY` alias checks
///   ([`check_grouping_element_aliases`]) and nested aggregation
///   ([`nesting::check_nested_aggregation_in_items`]) in a `CALL { … }`
///   subquery body, a `WHEN`/`ELSE` arm, a UNION arm beyond the head, a
///   NEXT stage, an `EXISTS`/`COUNT`/`COLLECT { … }` subquery body —
///   through the one whole-tree pass ([`check_statement_tree_projections`]);
///   the scope-sensitive checks remain top-level-only
///
pub fn validate_aggregation_semantics(stmt: &Statement) -> Result<(), EngineError> {
    // The statement's VALUE-constant names through the one derivation
    // over the canonical traversal — this pass keeps no duplicate policy
    // of its own (the type pass's admission owns that).
    let mut value_consts: IdentHashSet<SmallName> = IdentHashSet::default();
    StmtRef::Real(stmt).extend_value_def_names(&mut value_consts);
    let mut scope: IdentHashSet<SmallName> = IdentHashSet::default();

    for clause in &stmt.clauses {
        if let Some(parts) = projection_parts(clause) {
            check_grouping_element_aliases(parts.group_by, parts.items)?;
            let grouping_key_exprs = grouping_key_exprs(parts.group_by, parts.items);
            check_projection_items(parts.items, &grouping_key_exprs, &value_consts)?;
            check_clause_aggregate_arity(parts.items, &grouping_key_exprs, parts.order_by)?;

            order_by::check_projection_subclauses(
                &parts,
                &grouping_key_exprs,
                &scope,
                &value_consts,
            )?;
        }
        crate::call_scope::advance_scope(&mut scope, clause);
    }
    check_statement_tree_projections(stmt)
}

/// The scope-free projection rules over every statement body: the clause
/// visitor of the one whole-tree walk ([`walk_statement_tree`]) reaches
/// the projection clauses of every nested body — `CALL { … }` subquery
/// bodies at any depth, `WHEN`/`ELSE` arms, UNION arms beyond the head,
/// NEXT stages, and `EXISTS`/`COUNT`/`COLLECT { … }` subquery bodies —
/// so each body's items answer the same scope-free rules the top-level
/// clause loop applies (`check_grouping_element_aliases`,
/// `check_nested_aggregation_in_items` and `check_clause_aggregate_arity`). The head's own clauses re-answer
/// the driver loop's checks through the same helpers, a no-op: the loop
/// already passed them, and both checks are pure. That loop keeps its own
/// invocations deliberately — alias validation precedes projection checks
/// and the nesting check interleaves with the non-constant and ambiguity
/// checks per item, ahead of the next item, which a tail pass cannot spell;
/// removing them would flip which error a doubly-violating item list
/// reports first. The other projection checks stay top-level-only (they
/// are scope-sensitive — they track bindings across the enclosing body's
/// clause sequence, which a nested body cannot see soundly), while these
/// rules read one projection clause at a time and apply everywhere a
/// projection clause can sit.
fn check_statement_tree_projections(stmt: &Statement) -> Result<(), EngineError> {
    let mut check_items = |clause: &Clause| match projection_parts(clause) {
        Some(parts) => {
            check_grouping_element_aliases(parts.group_by, parts.items)?;
            check_nested_aggregation_in_items(parts.items)?;
            check_clause_aggregate_arity(
                parts.items,
                &grouping_key_exprs(parts.group_by, parts.items),
                parts.order_by,
            )
        }
        None => Ok(()),
    };
    let mut skip_stmt = |_: StmtRef<'_>| -> Result<(), EngineError> { Ok(()) };
    let mut skip_expr = |_: &Expr| Ok(());
    walk_statement_tree(stmt, &mut skip_stmt, &mut check_items, &mut skip_expr)
}

/// The family's shared test entry: parse and run the full driver — the
/// level the ORDER BY policies are judged at (the battery-only level is
/// each concern module's own helper).
#[cfg(test)]
fn validate_semantics(query: &str) -> Result<(), EngineError> {
    let stmt = relate_parser::parse(query).unwrap();
    validate_aggregation_semantics(&stmt)
}

#[cfg(test)]
mod tests;
