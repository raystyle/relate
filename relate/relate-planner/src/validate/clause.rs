//! Per-clause semantic checks. `validate_part_with_env` dispatches one of these.

use relate_core::{Error, Result};
use relate_front::validate::WriteClause;
use relate_ir::{
    CallArgs, Clause, Expr, OrderItem, PathPattern, Query, RemoveItem, SetItem, YieldItems,
};
use relate_names::SmallName;

use crate::agg::{
    check_agg_projections_scoped, check_where_subclause, refuse_aggregation, reject_agg_in_pred,
    reject_order_by_agg, relaxed_imports, SubclauseScope,
};
use crate::binding::{
    bind_create_path, bind_path, projected_bindings, refuse_value_const_rebind, resolve_bound,
    Binding, Env, EnvBridge,
};
use crate::expr_check::{
    check_expr, check_nonneg_int_arg, check_pred, is_delete_target,
    reject_label_target_on_non_node, ExprCtx,
};
use crate::names::catalog_output_names;
use crate::pattern::{
    check_juxtaposition, check_path_exprs, check_write_label_exprs, check_write_rels,
    collect_qpp_group_names,
};

use super::chain::validate_nested_body;
use super::safe_mode::{
    check_delete_provenance, check_remove_provenance, check_set_provenance, expr_provenance,
    join_prov_envs, project_provenance, record_call_yield_provenance, record_create_provenance,
    record_match_provenance, ProvEntry, ProvEnv,
};
use super::write::ClausePosition;
use super::{name_is_admissible, Scope};

pub(super) fn check_catalog_clause(env: &mut Env, command: &relate_parser::Clause) -> Result<()> {
    for name in catalog_output_names(command) {
        env.insert(name, Binding::Value);
    }

    Ok(())
}

pub(super) fn check_match_clause(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    clause: &Clause,
) -> Result<()> {
    let Clause::Match {
        optional,
        patterns,
        where_clause,
        search,
        ..
    } = clause
    else {
        unreachable!("clause arm");
    };
    let mut group_names = std::collections::HashSet::new();
    for pattern in patterns {
        collect_qpp_group_names(&pattern.elements, &mut group_names, &scope.env)?;
    }
    crate::pattern::check_shortest_path_bound_relationships(
        patterns,
        &scope.env,
        &scope.shadowable,
    )?;
    for p in patterns {
        check_juxtaposition(p)?;
        bind_path(&mut scope.env, p, &scope.shadowable)?;
    }
    for p in patterns {
        check_path_exprs(scope.expr_ctx(), is_write_procedure, p)?;
    }
    if let Some(search) = search {
        for expr in search.spec.exprs() {
            check_expr(scope.expr_ctx(), is_write_procedure, expr)?;
        }
        // The front checks local names. The planner also sees bindings
        // carried into this body, including scoped CALL imports: every
        // score name of the clause (outer and per-source) binds under the
        // one refuse-a-collision rule.
        for alias in search.score_vars() {
            if scope
                .env
                .insert_name(alias.clone(), Binding::Value)
                .is_some()
            {
                return Err(Error::semantic(format!(
                    "VariableAlreadyDefined: variable '{alias}' is already defined"
                )));
            }
        }
        if let Some(post) = &search.post_where {
            check_match_where(scope.expr_ctx(), is_write_procedure, post)?;
        }
    }
    if let Some(w) = where_clause {
        check_match_where(scope.expr_ctx(), is_write_procedure, w)?;
    }
    if let Some(prov) = &mut scope.safe_mode {
        record_match_provenance(
            prov,
            *optional,
            patterns,
            where_clause.as_ref(),
            search.as_deref(),
        );
    }

    Ok(())
}

/// The MATCH WHERE policy: an aggregation is rejected outright — a
/// MATCH's WHERE is a per-row filter, never a HAVING (the aggregating
/// WHERE is the projection subclause's, ADR-0453) — and the predicate is
/// checked. A quantified path pattern exempts nothing: the reference
/// engine rejects the aggregate there too (REL8-2592 — a QPP-bearing
/// MATCH's aggregating WHERE used to slip past this check, failing only
/// at execution on a populated graph and silently accepting on an empty
/// one). Every WHERE a MATCH carries goes through it — a plain MATCH's
/// single WHERE and both halves of a SEARCH MATCH's split outer WHERE
/// (ADR-0678) alike.
fn check_match_where(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    w: &Expr,
) -> Result<()> {
    reject_agg_in_pred(w)?;
    check_pred(ctx, is_write_procedure, w)
}

/// The one write-clause pattern sequence, shared by CREATE and MERGE:
/// the juxtaposition gate over every pattern first — the pair is the
/// pattern grammar's rule, so it answers before any write restriction,
/// within one pattern and across a comma-separated list alike — then
/// the write restrictions, then the binding and expression walks.
/// Expressions in one updating clause observe only the scope entering
/// the clause, never entities created alongside them, so every
/// pattern's label expressions read the one input-scope snapshot;
/// all shape checks run before all binds (the loop order CREATE's
/// comma-separated patterns always had; MERGE's single pattern
/// degenerates to the same sequence).
fn check_write_patterns(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    patterns: &[PathPattern],
    clause: WriteClause,
) -> Result<()> {
    for p in patterns {
        check_juxtaposition(p)?;
    }
    let input_env = scope.env.clone();
    let input_ctx = scope.expr_ctx().with_env(&input_env);
    for p in patterns {
        check_write_rels(p, clause)?;
        check_write_label_exprs(input_ctx, is_write_procedure, p)?;
    }
    for p in patterns {
        bind_create_path(&mut scope.env, p, &scope.shadowable)?;
        check_path_exprs(scope.expr_ctx(), is_write_procedure, p)?;
    }

    Ok(())
}

pub(super) fn check_create_clause(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    patterns: &[PathPattern],
) -> Result<()> {
    check_write_patterns(scope, is_write_procedure, patterns, WriteClause::Create)?;
    if let Some(prov) = &mut scope.safe_mode {
        record_create_provenance(prov, patterns);
    }
    Ok(())
}

pub(super) fn check_merge_clause(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    pattern: &PathPattern,
    on_create: &[SetItem],
    on_match: &[SetItem],
) -> Result<()> {
    check_write_patterns(
        scope,
        is_write_procedure,
        std::slice::from_ref(pattern),
        WriteClause::Merge,
    )?;
    if let Some(prov) = &mut scope.safe_mode {
        record_create_provenance(prov, std::slice::from_ref(pattern));
    }
    for item in on_create.iter().chain(on_match.iter()) {
        check_set_item(scope.expr_ctx(), is_write_procedure, item)?;
    }
    if let Some(prov) = &scope.safe_mode {
        check_set_provenance(prov, on_create)?;
        check_set_provenance(prov, on_match)?;
    }

    Ok(())
}

pub(super) fn check_call_clause(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    position: ClausePosition<'_>,
    name: &SmallName,
    args: &CallArgs,
    yield_items: &YieldItems,
    where_clause: Option<&Expr>,
) -> Result<()> {
    for a in args.args() {
        check_expr(scope.expr_ctx(), is_write_procedure, a)?;
        refuse_aggregation(a, "CALL arguments")?;
    }
    let star = matches!(yield_items, YieldItems::Star);
    if star && !position.is_lone_substantive() {
        return Err(Error::syntax(
            "UnexpectedSyntax: YIELD * is not allowed in in-query CALL",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for yield_name in yield_items.effective_names() {
        if !name_is_admissible(&scope.env, &mut seen, yield_name) {
            return Err(yield_name.with_str(Error::duplicate_variable));
        }
        scope.env.insert_name(yield_name.clone(), Binding::Value);
    }
    if let Some(predicate) = where_clause {
        check_pred(scope.expr_ctx(), is_write_procedure, predicate)?;
    }
    if let Some(prov) = &mut scope.safe_mode {
        record_call_yield_provenance(
            prov,
            name,
            yield_items.effective_names().cloned(),
            where_clause,
        );
    }

    Ok(())
}

/// Whether `e` is a label predicate, seen through the `NOT` that lowering
/// wraps around `IS NOT LABELED` (the sibling `IS NOT ...` predicates
/// carry `negated` on their variant; the label form is the one that
/// lowers to `Unary { Not, LabelPredicate }`).
fn is_label_predicate(e: &Expr) -> bool {
    match e {
        Expr::LabelPredicate { .. } => true,
        Expr::Unary {
            op: relate_ir::UnaryOp::Not,
            expr,
        } => is_label_predicate(expr),
        _ => false,
    }
}

pub(super) fn check_delete_clause(
    scope: &Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    expressions: &[Expr],
) -> Result<()> {
    for e in expressions {
        check_expr(scope.expr_ctx(), is_write_procedure, e)?;
        if is_label_predicate(e) {
            return Err(Error::syntax(
                "InvalidDelete: cannot delete a literal or label expression",
            ));
        }
        if !is_delete_target(e) {
            return Err(Error::syntax(
                "InvalidArgumentType: DELETE requires a node, relationship, or path",
            ));
        }
        if let Expr::Variable(v) = e {
            if resolve_bound(&scope.env, v)?.is_statically_non_map() {
                return Err(Error::syntax("InvalidDelete: cannot delete a non-entity"));
            }
        }
    }
    if let Some(prov) = &scope.safe_mode {
        check_delete_provenance(prov, expressions)?;
    }

    Ok(())
}

/// `SET x:Label` / `SET labels(x) = …`'s compile-time non-node rejection
/// text (REL8-2781): a label target whose binding is a statically-known
/// non-node kind rejects at plan time — the phase and class the
/// reference's semantic analysis rejects with (live 2026.10.1, probed:
/// `Neo.ClientError.Statement.SyntaxError`, worded `Type mismatch:
/// expected Node but was <kind>` there) — so a zero-row statement fails
/// exactly like a matching one. Owned here, the gate's one home: the
/// executor's resolver answers the runtime half (a per-row `TypeError`
/// naming the found value) and never reads this text.
const SET_LABEL_TARGET_ERR: &str = "SET labels() requires a node";

/// `REMOVE x:Label`'s twin of [`SET_LABEL_TARGET_ERR`]: the reference
/// rejects the REMOVE spelling with the same phase, class and sentence
/// shape as SET's (probed), so the gate keeps the per-verb authored pair.
const REMOVE_LABEL_TARGET_ERR: &str = "REMOVE labels requires a node";

/// One `SET` item's per-item half — the SET clause's and MERGE's
/// `ON CREATE`/`ON MATCH` lists both validate item by item through it.
fn check_set_item(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    item: &relate_ir::SetItem,
) -> Result<()> {
    match item {
        relate_ir::SetItem::Property { target, value }
        | relate_ir::SetItem::ReplaceAll { target, value }
        | relate_ir::SetItem::MergeMap { target, value } => {
            check_expr(ctx, is_write_procedure, target)?;
            check_expr(ctx, is_write_procedure, value)?;
        }
        relate_ir::SetItem::Labels { target, .. } => {
            check_expr(ctx, is_write_procedure, target)?;
            reject_label_target_on_non_node(ctx.env, target, SET_LABEL_TARGET_ERR)?;
        }
        relate_ir::SetItem::LabelsFunction { target, value, .. } => {
            check_expr(ctx, is_write_procedure, target)?;
            reject_label_target_on_non_node(ctx.env, target, SET_LABEL_TARGET_ERR)?;
            check_expr(ctx, is_write_procedure, value)?;
        }
    }
    Ok(())
}

/// One `REMOVE` item's per-item half, beside [`check_set_item`].
fn check_remove_item(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    item: &relate_ir::RemoveItem,
) -> Result<()> {
    match item {
        relate_ir::RemoveItem::Property { target } => {
            check_expr(ctx, is_write_procedure, target)?;
        }
        relate_ir::RemoveItem::Labels { target, .. } => {
            check_expr(ctx, is_write_procedure, target)?;
            reject_label_target_on_non_node(ctx.env, target, REMOVE_LABEL_TARGET_ERR)?;
        }
    }
    Ok(())
}

pub(super) fn check_set_clause(
    scope: &Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    items: &[SetItem],
) -> Result<()> {
    for item in items {
        check_set_item(scope.expr_ctx(), is_write_procedure, item)?;
    }
    if let Some(prov) = &scope.safe_mode {
        check_set_provenance(prov, items)?;
    }

    Ok(())
}

pub(super) fn check_remove_clause(
    scope: &Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    items: &[RemoveItem],
) -> Result<()> {
    for item in items {
        check_remove_item(scope.expr_ctx(), is_write_procedure, item)?;
    }
    if let Some(prov) = &scope.safe_mode {
        check_remove_provenance(prov, items)?;
    }

    Ok(())
}

/// LET's own rebinding policy: a `LET` item re-binds a name the scope
/// already carries (`VariableAlreadyBound`) and may not aggregate
/// ([`crate::agg::refuse_aggregation`], the one binding-site gate) —
/// stated apart from the `WITH` projection policy it shares a clause
/// shape with, so each rule reads on its own.
fn check_let_rebinding(items: &[relate_ir::Projection], scope: &Scope) -> Result<()> {
    for item in items.iter().filter(|item| !matches!(item.expr, Expr::Star)) {
        let Some(name) = item.alias.as_ref() else {
            continue;
        };
        if scope.env.contains_name(name) {
            return Err(Error::syntax(format!(
                "VariableAlreadyBound: LET cannot rebind `{name}`"
            )));
        }
        refuse_aggregation(&item.expr, "LET")?;
    }
    Ok(())
}

/// The ORDER BY / SKIP / LIMIT subclause battery a `WITH` and a `RETURN`
/// share, one spelling: every ORDER BY key passes
/// [`SubclauseScope::check_order_key`] with the expression check over
/// the boundary's order-key environment, and SKIP /
/// LIMIT are checked and must be non-negative integers. An empty
/// battery is a no-op.
fn check_order_skip_limit(
    order: &[OrderItem],
    skip: Option<&Expr>,
    limit: Option<&Expr>,
    order_ctx: ExprCtx<'_>,
    subclauses: &SubclauseScope<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Result<()> {
    for o in order {
        subclauses.check_order_key(&o.expr, || {
            subclauses.with_subclause_ctx(order_ctx, &o.expr, |ctx| {
                check_expr(ctx, is_write_procedure, &o.expr)
            })
        })?;
    }
    for bound in [skip, limit].into_iter().flatten() {
        subclauses.with_subclause_ctx(order_ctx, bound, |ctx| {
            check_expr(ctx, is_write_procedure, bound)
        })?;
        check_nonneg_int_arg(bound)?;
    }
    Ok(())
}

/// The subclauses a `WITH` or `RETURN` projection carries after its items,
/// plus the two facts the clause derived for them: its `projected` names
/// and the per-row-constant set its aggregating `keys` read (a `WITH`'s
/// demoted set — a declared import the projection drops loses its
/// standing; a `RETURN`'s own undemoted set).
struct ProjectionTail<'a> {
    order: &'a [OrderItem],
    skip: Option<&'a Expr>,
    limit: Option<&'a Expr>,
    where_clause: Option<&'a Expr>,
    projected: &'a Env,
    keys: &'a crate::agg::Imports,
}

/// A projection's ORDER BY / SKIP / LIMIT and (for `WITH`) WHERE, checked
/// once for both clauses against the clause's `subclauses` facts. The
/// subclauses read the incoming scope extended with the projected names;
/// a subquery-expression body inside sees no name the projection dropped
/// from its row ([`SubclauseScope::with_subclause_ctx`]).
fn check_projection_tail(
    scope: &Scope,
    subclauses: &SubclauseScope<'_>,
    tail: ProjectionTail<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Result<()> {
    reject_order_by_agg(subclauses, tail.order, tail.keys)?;
    if tail.order.is_empty()
        && tail.skip.is_none()
        && tail.limit.is_none()
        && tail.where_clause.is_none()
    {
        return Ok(());
    }
    let mut order_env = scope.env.clone();
    order_env.extend(
        tail.projected
            .iter()
            .map(|(name, kind)| (name.clone(), *kind)),
    );
    let order_ctx = scope.expr_ctx().with_env(&order_env);
    check_order_skip_limit(
        tail.order,
        tail.skip,
        tail.limit,
        order_ctx,
        subclauses,
        is_write_procedure,
    )?;
    if let Some(w) = tail.where_clause {
        check_where_subclause(subclauses, tail.keys, w)?;
        subclauses
            .with_subclause_ctx(order_ctx, w, |ctx| check_pred(ctx, is_write_procedure, w))?;
    }
    Ok(())
}

pub(super) fn check_with_clause(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    clause: &Clause,
) -> Result<()> {
    let Clause::With {
        distinct,
        items,
        group_by,
        order,
        skip,
        limit,
        where_clause,
        origin,
        ..
    } = clause
    else {
        unreachable!("clause arm");
    };
    if *origin == relate_ir::WithOrigin::Let {
        check_let_rebinding(items, scope)?;
    }
    let mut seen = std::collections::HashMap::new();
    for (i, item) in items.iter().enumerate() {
        if matches!(item.expr, Expr::Star) {
            continue;
        }
        if super::is_unaliased_expression(item) {
            return Err(Error::syntax(
                "NoExpressionAlias: WITH expressions must be aliased",
            ));
        }
        let name = item.output_name(i);
        refuse_value_const_rebind(scope.value.consts(), &name, &item.expr)?;
        if seen.contains_key(&name) {
            return Err(Error::syntax(format!(
                "ColumnNameConflict: `{name}` is already defined"
            )));
        }
        seen.insert(name, ());
    }
    for item in items {
        check_expr(scope.expr_ctx(), is_write_procedure, &item.expr)?;
    }
    let has_star = items.iter().any(|item| matches!(item.expr, Expr::Star));
    let projected = projected_bindings(&scope.env, items);
    // ADR-0453: an import stays a per-row constant only while this
    // projection still carries it — a `WITH` that drops the name demotes
    // it back to the ordinary grouping-key discipline
    // (CollectListConcat "unprojected outer variable in a CALL subquery").
    // The VALUE constants ride the scope's facts, never this set: they
    // are per-row constants whatever the projection carries, so the
    // aggregation checks admit them through their own relaxed set.
    let effective: crate::agg::Imports = scope
        .imports
        .iter()
        .filter(|n| (has_star && scope.env.contains_key(*n)) || projected.contains_key(*n))
        .cloned()
        .collect();
    check_agg_projections_scoped(
        items,
        group_by.as_deref(),
        &effective,
        &scope.env,
        &scope.value,
    )?;
    // The aggregating keys read the demoted set: a declared import this
    // projection drops loses its per-row-constant standing, a VALUE
    // constant never does.
    let demoted = relaxed_imports(&effective, scope.value.consts());
    // The non-aggregating subclauses read the clause's own per-row-constant
    // set: the whole declared import set plus the VALUE constants — the
    // projection's carrying decisions do not demote a constant.
    let carried = relaxed_imports(&scope.imports, scope.value.consts());
    let subclauses =
        SubclauseScope::new(items, group_by.as_deref(), *distinct, &carried, &scope.env);
    check_projection_tail(
        scope,
        &subclauses,
        ProjectionTail {
            order,
            skip: skip.as_ref(),
            limit: limit.as_ref(),
            where_clause: where_clause.as_ref(),
            projected: &projected,
            keys: &demoted,
        },
        is_write_procedure,
    )?;
    let projected_prov = scope
        .safe_mode
        .as_ref()
        .map(|prov| project_provenance(prov, items, limit.as_ref(), where_clause.as_ref()));
    scope.advance_with_projection(projected, projected_prov, has_star);

    Ok(())
}

pub(super) fn check_return_clause(
    scope: &Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    clause: &Clause,
) -> Result<()> {
    let Clause::Return {
        items,
        group_by,
        order,
        skip,
        limit,
        distinct,
        ..
    } = clause
    else {
        unreachable!("clause arm");
    };
    if items.iter().any(|item| matches!(item.expr, Expr::Star))
        && crate::names::star_expands_nothing(scope.env.keys(), scope.value.star_excluded())
    {
        return Err(Error::syntax(
            "NoVariablesInScope: RETURN * requires variables in scope",
        ));
    }
    let mut seen = std::collections::HashMap::new();
    for item in items {
        let Some(name) = item.alias.clone() else {
            continue;
        };
        if seen.contains_key(&name) {
            return Err(Error::syntax(format!(
                "ColumnNameConflict: `{name}` is already defined"
            )));
        }
        seen.insert(name, ());
    }
    for item in items {
        check_expr(scope.expr_ctx(), is_write_procedure, &item.expr)?;
    }
    check_agg_projections_scoped(
        items,
        group_by.as_deref(),
        &scope.imports,
        &scope.env,
        &scope.value,
    )?;
    // A `RETURN`'s subclauses and aggregating keys both read the clause's
    // own per-row-constant set, undemoted: the declared imports plus the
    // VALUE constants.
    let carried = relaxed_imports(&scope.imports, scope.value.consts());
    let subclauses =
        SubclauseScope::new(items, group_by.as_deref(), *distinct, &carried, &scope.env);
    // Only an ORDER BY / SKIP / LIMIT reads the projected names.
    let projected = if order.is_empty() && skip.is_none() && limit.is_none() {
        Env::new()
    } else {
        projected_bindings(&scope.env, items)
    };
    check_projection_tail(
        scope,
        &subclauses,
        ProjectionTail {
            order,
            skip: skip.as_ref(),
            limit: limit.as_ref(),
            where_clause: None,
            projected: &projected,
            keys: &carried,
        },
        is_write_procedure,
    )?;

    Ok(())
}

pub(super) fn check_unwind_clause(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    expression: &Expr,
    alias: &SmallName,
) -> Result<()> {
    check_expr(scope.expr_ctx(), is_write_procedure, expression)?;
    scope.refuse_value_const_shadow(alias)?;
    scope
        .env
        .insert_name(alias.clone(), Binding::of_unwind_source(expression));
    if let Some(prov) = &mut scope.safe_mode {
        let entry = expr_provenance(expression, prov);
        prov.insert(alias.to_string(), entry);
    }

    Ok(())
}

pub(super) fn check_load_csv_clause(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    url: &Expr,
    variable: &SmallName,
) -> Result<()> {
    check_expr(scope.expr_ctx(), is_write_procedure, url)?;
    scope.refuse_value_const_shadow(variable)?;
    scope.env.insert_name(variable.clone(), Binding::Map);
    if let Some(prov) = &mut scope.safe_mode {
        prov.insert(variable.to_string(), ProvEntry::narrowed());
    }

    Ok(())
}

/// One conditional arm's per-arm policy — the predicate scope check,
/// the terminal-RETURN alias rule (this site's text), and the arm body's
/// whole-chain stage validation ([`StageSeed::branch`]'s role: every
/// stage validates, a conditional in a later `NEXT` stage included) —
/// returning the arm's output columns (the driver's own names
/// derivation, the same empty-seed computation every arm's always
/// used). The one spelling the first arm and every later arm read.
fn check_conditional_arm(
    predicate: Option<&Expr>,
    query: &Query,
    scope: &Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
) -> Result<(Vec<String>, Option<ProvEnv>)> {
    if let Some(predicate) = predicate {
        check_pred(scope.expr_ctx(), is_write_procedure, predicate)?;
    }
    super::refuse_unaliased_terminal_returns(
        query,
        "NoExpressionAlias: expressions returned by conditional clauses must use AS",
    )?;
    super::chain::validate_query_with_provenance(
        query,
        super::chain::StageSeed::branch(scope),
        is_write_procedure,
        super::chain::ConcludingScope::Judged,
    )
}

pub(super) fn check_conditional_clause(
    scope: &mut Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    clause: &Clause,
) -> Result<()> {
    let Clause::Conditional {
        branches,
        else_query,
    } = clause
    else {
        unreachable!("clause arm");
    };
    super::conditional::refuse_mixed_arm_classes(
        branches,
        else_query.as_deref(),
        is_write_procedure,
    )?;
    let mut bodies = relate_ir::try_conditional_arm_bodies(branches, else_query.as_deref())?;
    let (predicate, first) = bodies
        .next()
        .expect("the fallible arm enumeration refused the branchless conditional");
    let (expected, mut next_prov) =
        check_conditional_arm(predicate, first, scope, is_write_procedure)?;
    for (predicate, query) in bodies {
        let (names, arm_prov) = check_conditional_arm(predicate, query, scope, is_write_procedure)?;
        if !relate_model::name_list::same_name_multiset(&expected, &names) {
            return Err(Error::syntax(
                "ColumnNameConflict: conditional branches must return the same columns",
            ));
        }
        if let (Some(acc), Some(p)) = (&mut next_prov, arm_prov) {
            join_prov_envs(acc, p);
        }
    }
    let mut next: Env = expected
        .iter()
        .map(|name| (name.clone(), Binding::Value))
        .collect();
    for import in &scope.imports {
        if let Some(binding) = scope.env.get(import) {
            next.entry(import.clone()).or_insert(*binding);
        }
        if let (Some(prev), Some(acc)) = (&scope.safe_mode, &mut next_prov) {
            if let Some(entry) = prev.get(import) {
                acc.entry(import.clone()).or_insert_with(|| entry.clone());
            }
        }
    }
    scope.advance_projection(next, next_prov, &expected);

    Ok(())
}

pub(super) fn check_foreach_clause(
    scope: &Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    variable: &SmallName,
    list: &Expr,
    clauses: &[Clause],
) -> Result<()> {
    check_expr(scope.expr_ctx(), is_write_procedure, list)?;
    let list_prov = scope
        .safe_mode
        .as_ref()
        .map(|prov| expr_provenance(list, prov));
    validate_nested_body(
        clauses,
        super::Scope::foreach_body(scope, variable, list_prov),
        is_write_procedure,
    )?;

    Ok(())
}

pub(super) fn check_use_clause(
    scope: &Scope,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    position: ClausePosition<'_>,
    graph: &Expr,
) -> Result<()> {
    let all_use_before = position.only_routing_before();
    let after_importing_with =
        position.index == 1 && matches!(position.clauses.first(), Some(Clause::With { .. }));
    if !all_use_before && !after_importing_with {
        return Err(Error::syntax(
            "InvalidPlacementOfUseClause: USE must be the first clause",
        ));
    }
    if crate::use_target::static_graph_name(graph).is_none() {
        if let Some(args) = crate::use_target::graph_selector_args(graph) {
            for arg in args {
                check_expr(scope.expr_ctx(), is_write_procedure, arg)?;
            }
        } else {
            check_expr(scope.expr_ctx(), is_write_procedure, graph)?;
        }
    }

    Ok(())
}
