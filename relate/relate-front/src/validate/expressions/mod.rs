//! Expression-position rules: pattern predicates in WHERE, patterns in
//! RETURN/WITH projections and SET values, `labels()`/`type()` and
//! property access on statically-known path/node variables (one
//! static-kind rule family, run at every expression position this walk
//! validates), and undefined-variable checks for the expression
//! positions they appear in. The DELETE-target admission policy lives in
//! its own concern module, [`delete`]; the expression-subquery body
//! family (the scope-aware visitor and the nested-body read walk) in
//! [`subquery`]; the static-kind rules in [`kind_rules`].

use crate::ident_hash::IdentHashSet;
use relate_model::HasSpan;
use relate_names::SmallName;

use relate_error::{EngineError, ErrorKind};
use relate_parser::{Clause, Expr, ExprKind, PatternElement, Statement};

use super::delete::check_delete_expr;
use super::scope::ExprScope;
use super::writes::{walk_write_elements, WriteClause};
use crate::agg::contains_aggregation;
use crate::ast::collect::{
    check_expr_vars_defined, check_name_defined, clause_introduced_names, interp_embeds,
    stage_chain, union_chain, walk_expr_scoped, NameBinding, NameSet, StagePos,
};
use crate::ast::stmt_ref::{extend_value_def_names, StmtRef};
use crate::ast::tree::{contains_call_matching, walk_expr, SubqueryDescent};
use crate::call_scope::{arm_seed, ArmBoundary};

mod kind_rules;
mod subquery;
use kind_rules::check_static_kind_rules;
use subquery::{validate_subquery_expressions, SubqueryExprVisitor};

/// Validate expression-position constraints:
/// - Pattern predicates in WHERE must not introduce new (unbound) variables for relationships
///   or nodes that aren't already in scope.
/// - A single-node pattern predicate like `(n)` is not valid (InvalidArgumentType).
/// - Pattern predicates are legal only in the homes the pattern-position
///   policy names (predicate positions, a comprehension's WHERE filter,
///   the legacy `exists(<pattern>)` argument) and rejected in every value
///   position — a RETURN/WITH projection item, a SET value (the policy
///   lives in [`super::pattern`]).
/// - size() on a pattern predicate is invalid (UnexpectedSyntax, owned by
///   [`super::pattern`]).
/// - The static-kind rule family ([`check_static_kind_rules`]: property
///   access and `labels()` on a statically-known path variable,
///   `type()` on a statically-known node variable) runs at every
///   expression position this walk validates — the WITH/RETURN item
///   lists, the MATCH's element-pattern, path-pattern and own WHEREs, and
///   the WITH's WHERE against its projection view — never a per-position
///   subset.
/// - DELETE targets are admitted by [`super::delete::check_delete_expr`]'s
///   one stated rule, and MERGE/CREATE patterns reject element-pattern
///   predicates.
pub fn validate_expression_constraints(stmt: &Statement) -> Result<(), EngineError> {
    let mut scope = ExprScope::default();
    validate_value_defs(StmtRef::Real(stmt).all_value_defs(), &mut scope)?;
    validate_expression_constraints_in_clauses(&stmt.clauses, &mut scope)
}

fn validate_value_defs<'a>(
    value_defs: impl IntoIterator<Item = &'a relate_parser::ValueClause>,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    for vc in value_defs {
        let mut clause_bindings = Vec::with_capacity(vc.bindings.len());
        for binding in &vc.bindings {
            let mut visitor = SubqueryExprVisitor::new(scope.subquery_input_seed());
            walk_expr_scoped(&binding.expr, &mut visitor)?;
            check_value_position_rules(&binding.expr, "VALUE definition", scope)?;
            clause_bindings.push((binding.name.clone(), scope.classify_expr(&binding.expr)));
        }
        for (name, kind) in clause_bindings {
            scope.bind_value_const(name, kind);
        }
    }
    Ok(())
}

/// The clause-list walk behind [`validate_expression_constraints`], factored
/// out so a CALL-subquery body and an expression subquery (`COUNT`/`EXISTS`/
/// `COLLECT`) are checked against their own enclosing scope with the same
/// rules — a reference to an outer variable the body does not import is the
/// front end's `UndefinedVariable`, not a silently bound null (the CALL
/// boundary rides the carrier's outer names).
fn validate_expression_constraints_in_clauses(
    clauses: &[Clause],
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    for clause in clauses {
        // A clause's pattern variables bind here — names and kinds
        // together, the one pattern walk, plus a MATCH's SEARCH score
        // variable — before the arm below runs, so a MATCH's own WHERE
        // check, every later clause's, and the nested bodies inside the
        // clause's expressions all see the classification. A clause with
        // no pattern binds nothing.
        scope.bind_clause(clause)?;
        validate_subquery_expressions(clause, scope)?;
        match clause {
            Clause::Match(mc) => {
                validate_match_clause(mc, scope)?;
            }
            Clause::With(wc) => {
                validate_with_clause(wc, scope)?;
            }
            Clause::Return(rc) => {
                validate_return_clause(rc, scope)?;
            }
            Clause::Unwind(uw) => {
                validate_unwind_clause(uw, scope)?;
            }
            Clause::LoadCSV(lc) => {
                validate_loadcsv_clause(lc, scope)?;
            }
            Clause::Create(cc) => {
                validate_create_clause(cc, scope)?;
            }
            Clause::Set(sc) => {
                validate_set_clause(sc, scope)?;
            }
            Clause::Remove(rc) => {
                validate_remove_clause(rc, scope)?;
            }
            Clause::Delete(dc) => {
                validate_delete_clause(dc, scope)?;
            }
            Clause::CallProcedure(cp) => {
                validate_callprocedure_clause(cp, scope)?;
            }
            // The row-producing catalog commands, through the one catalog
            // classification (the same guard the scope walkers use): each
            // introduces its effective output columns into scope.
            c if crate::show_columns::is_catalog_clause(c) => {
                scope.bind_names(clause_introduced_names(c));
            }
            Clause::CallSubquery(csq) => {
                // The body is checked against the scope *before* the CALL's
                // own exports join it.
                validate_call_body(csq, scope)?;
                validate_callsubquery_clause(csq, scope)?;
            }
            Clause::Merge(mc) => {
                validate_merge_clause(mc, scope)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// The CALL-subquery body's expression rules under live 2026.10's import
/// semantics: a scope-clause body sees exactly its imported names; a naked
/// `CALL { … }` body sees only what each UNION arm's leading importing
/// `WITH` names (nothing at all when the arm has none). Without this, an
/// outer name the body never imported resolved to the outer row and a query
/// live Neo4j rejects (`Variable `x` not defined`) ran silently.
fn validate_call_body(
    csq: &relate_parser::CallSubqueryClause,
    caller: &ExprScope,
) -> Result<(), EngineError> {
    // The caller's names, one snapshot every arm's seed derivation reads.
    let caller_names = caller.name_snapshot();
    for arm in union_chain(&csq.statement) {
        // The scope clause decides the arm's whole visibility mode in one
        // classification — the CALL-scope home's [`arm_seed`]: the names
        // it starts from, and how they survive a body `WITH`.
        let seed = arm_seed(&csq.scope, &arm.clauses, &caller_names);
        // One carrier for the whole arm: the stage chain (`NEXT` stages)
        // threads it exactly as the name scope threads, so a name an
        // earlier stage classified — a WITH's carried alias — keeps its
        // classification in every later stage's checks. The seed derives
        // from one source: the arm's visible names, with the caller's
        // kinds for exactly those names. Only a naked body's arms arm
        // the import boundary (a scope clause's imports stay visible for
        // the whole body; the planner's binder owns unimported names
        // there).
        let mut scope = ExprScope::seeded(seed.names, caller);
        match seed.boundary {
            ArmBoundary::Sticky => scope.keep_visible(),
            ArmBoundary::ImportingWith => {
                scope.carry_outer_boundary(caller.name_snapshot());
            }
        }
        // The statement-level VALUE definitions scope over every arm of
        // the body's UNION chain: each arm's fresh seed binds them.
        validate_value_defs(&csq.statement.value_defs, &mut scope)?;
        for (stage, pos) in stage_chain(arm) {
            // The head stage's own statement-level definitions are the
            // ones the arm seed above just bound; a non-head stage's are
            // its own (the parser places block-level `VALUE` on the head
            // only, and braces every composite stage into a `CALL`).
            if pos == StagePos::Next {
                validate_value_defs(&stage.value_defs, &mut scope)?;
            }
            let mut arm_consts = IdentHashSet::default();
            extend_value_def_names(&stage.arm_value_defs, &mut arm_consts);
            validate_value_defs(&stage.arm_value_defs, &mut scope)?;
            validate_expression_constraints_in_clauses(&stage.clauses, &mut scope)?;
            // The stage-local constants' NEXT-boundary retention — the
            // one fold, retained set and enclosing exception inside it.
            scope.drop_stage_value_consts(stage, &arm_consts);
        }
    }
    Ok(())
}

/// The Match clause's expression constraints: the body of the clause
/// dispatch above. The pattern's names and kinds (and the SEARCH score
/// variable) are already bound — the dispatch's pre-arm step — so the
/// arm only checks, against the committed carrier.
fn validate_match_clause(
    mc: &relate_parser::MatchClause,
    scope: &ExprScope,
) -> Result<(), EngineError> {
    // Collect bound variables from match pattern
    //
    // The same path variable cannot be assigned to more than one
    // top-level path pattern of a single MATCH clause's
    // comma-separated graph pattern: a path variable is always an
    // unconditional singleton and cannot appear in a later constituent
    // of the conjunction.
    let mut path_vars_this_match: IdentHashSet<SmallName> = IdentHashSet::default();
    for path in &mc.pattern {
        for name in path.path_names() {
            if !path_vars_this_match.insert(name.clone()) {
                return Err(name
                    .with_str(EngineError::duplicate_variable)
                    .located(path.span()));
            }
        }
    }
    check_pattern_wheres(&mc.pattern, scope)?;
    // Validate WHERE expression. The carrier arrives with this clause's
    // own pattern entities already classified (the dispatch's pre-arm
    // bind step), so the gate and the kind rules read the full
    // classification.
    if let Some(where_expr) = &mc.where_expr {
        check_clause_where(where_expr, scope, WhereScopeCheck::AllVarsDefined)?;
    }
    Ok(())
}

/// The gate pair every pattern-side `WHERE` owes (an element-pattern `WHERE`
/// or a parenthesized path pattern's own `WHERE`).
fn check_pattern_where(where_expr: &Expr, scope: &ExprScope) -> Result<(), EngineError> {
    check_expr_vars_defined(where_expr, scope)?;
    check_static_kind_rules(where_expr, scope)
}

/// Validate every element-pattern `WHERE` (CIP-17/18) and parenthesized path
/// `WHERE` across a `MATCH` clause's pattern list. A `Quantified` element's
/// own per-iteration `WHERE` (and any element `WHERE` inside its operand) is
/// deliberately skipped here because local group variables are validated on
/// the lowered IR in `relate-planner`.
fn check_pattern_wheres(
    pattern: &[relate_model::Spanned<relate_parser::PatternPath>],
    scope: &ExprScope,
) -> Result<(), EngineError> {
    for path in pattern {
        for elem in &path.elements {
            let where_expr = match elem {
                PatternElement::Node(np) => np.where_expr.as_ref(),
                PatternElement::Relationship(rp) => rp.where_expr.as_ref(),
                PatternElement::Quantified(_) => None,
            };
            if let Some(where_expr) = where_expr {
                check_pattern_where(where_expr, scope)?;
            }
        }
        if let Some(where_expr) = &path.where_expr {
            check_pattern_where(where_expr, scope)?;
        }
    }
    Ok(())
}

/// Which variable-scope gate runs between the pattern-predicate check and
/// the static-kind rules on a clause's trailing `WHERE`.
enum WhereScopeCheck {
    /// Every referenced variable must be bound in `scope` (`MATCH WHERE`).
    AllVarsDefined,
    /// Reject unimported outer references across a naked `CALL { … }`
    /// boundary (`CALL … YIELD … WHERE`).
    OuterBoundaryOnly,
    /// Variable definedness is owned by the projection/call-scope pass
    /// (`WITH … WHERE`).
    None,
}

/// The one trailing-`WHERE` validation gate shared by `MATCH`, `WITH`, and
/// `CALL … YIELD`: pattern predicates in `WHERE`, the clause's variable-scope
/// check, and the static-kind rule family.
fn check_clause_where(
    where_expr: &Expr,
    scope: &ExprScope,
    scope_check: WhereScopeCheck,
) -> Result<(), EngineError> {
    super::pattern::validate_expr_in_where(where_expr, scope)?;
    match scope_check {
        WhereScopeCheck::AllVarsDefined => check_expr_vars_defined(where_expr, scope)?,
        WhereScopeCheck::OuterBoundaryOnly => scope.reject_unimported_outer_refs(where_expr)?,
        WhereScopeCheck::None => {}
    }
    check_static_kind_rules(where_expr, scope)
}

/// The one per-expression value-position trio every value position
/// shares — a WITH/RETURN projection item and a VALUE binding alike: no
/// pattern predicate in a value position, no unimported outer reference
/// inside a CALL-subquery body (the carrier's boundary rule), and the
/// static-kind rule family. `position` names the value position in the
/// pattern rejection text and is the only per-site input.
fn check_value_position_rules(
    expr: &Expr,
    position: &str,
    scope: &ExprScope,
) -> Result<(), EngineError> {
    super::pattern::check_no_pattern_in_value_position(expr, position)?;
    scope.reject_unimported_outer_refs(expr)?;
    check_static_kind_rules(expr, scope)
}

/// The projection-item policy a WITH and a RETURN share, spelled once
/// over [`check_value_position_rules`]: the value-position trio for
/// every non-star item. `position` names the value position in the
/// pattern rejection text (`WITH projection`, `RETURN projection`) and
/// is the only per-clause input.
fn check_projection_items(
    items: &[relate_parser::ReturnItem],
    position: &str,
    scope: &ExprScope,
) -> Result<(), EngineError> {
    for item in items {
        if !item.all {
            check_value_position_rules(&item.expr, position, scope)?;
        }
    }
    Ok(())
}

/// The With clause's expression constraints: the body of the clause
/// dispatch above, over the shared scope carrier.
fn validate_with_clause(
    wc: &relate_parser::WithClause,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    // The projection items, against the input's kinds — the
    // classification the items themselves are read under.
    check_projection_items(&wc.items, "WITH projection", scope)?;
    // The projection's committed carrier, derived ONCE: the tail's commit
    // below and the WHERE's same-clause-alias view
    // ([`ExprScope::with_projection`]) both consume it, so the two can
    // never disagree and the fold never runs twice.
    let projected = scope.projected(&wc.items);
    // WITH WHERE can have pattern predicates, checked against the WHERE's
    // view: the clause's input plus this projection's own output — a
    // same-clause alias is referenceable exactly as it is to every clause
    // after this one (the projection resets the scope only from the next
    // clause on). The kind rules read the same view, and the nested
    // bodies inside the WHERE seed from it
    // ([`ExprScope::expression_view`], the same policy).
    if let Some(where_expr) = &wc.where_expr {
        let where_scope = scope.with_projection(&projected);
        check_clause_where(where_expr, &where_scope, WhereScopeCheck::None)?;
    }
    // Commit the projection: the scope the following clauses see, names
    // and kinds together.
    *scope = projected;
    Ok(())
}

/// The Return clause's expression constraints: the body of the clause
/// dispatch above, reading the committed scope carrier (RETURN binds
/// nothing).
fn validate_return_clause(
    rc: &relate_parser::ReturnClause,
    scope: &ExprScope,
) -> Result<(), EngineError> {
    check_projection_items(&rc.items, "RETURN projection", scope)
}

/// The Unwind clause's expression constraints: the body of the clause
/// dispatch above, over the shared scope and path-variable sets.
fn validate_unwind_clause(
    uw: &relate_parser::UnwindClause,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    scope.bind_name(uw.alias.clone());
    Ok(())
}

/// The LoadCSV clause's expression constraints: the body of the clause
/// dispatch above, over the shared scope and path-variable sets.
fn validate_loadcsv_clause(
    lc: &relate_parser::LoadCSVClause,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    scope.bind_name(lc.alias.clone());
    Ok(())
}

/// The Create clause's expression constraints: the body of the clause
/// dispatch above. The pattern's names and kinds are already bound —
/// the dispatch's pre-arm step ([`ExprScope::bind_clause`] binds every
/// pattern-bearing clause; the path variable rides the pattern usages,
/// the element variables [`walk_write_elements`]' own re-bind) — so the
/// arm only checks its write shapes.
fn validate_create_clause(
    cc: &relate_parser::CreateClause,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    for path in &cc.pattern {
        walk_write_elements(&path.elements, WriteClause::Create, scope)?;
    }
    Ok(())
}

/// The Set clause's expression constraints: the body of the clause
/// dispatch above, over the shared scope and path-variable sets.
fn validate_set_clause(
    sc: &relate_parser::SetClause,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    // The one SET-item rule, shared with MERGE's ON CREATE/ON MATCH SET.
    check_set_items(&sc.items, scope)
}

/// The Delete clause's expression constraints: the body of the clause
/// dispatch above, over the shared scope and path-variable sets.
fn validate_delete_clause(
    dc: &relate_parser::DeleteClause,
    scope: &ExprScope,
) -> Result<(), EngineError> {
    // Check undefined variables and invalid argument types in DELETE
    for expr in &dc.expressions {
        // Check that DELETE expressions are variables, property access, or subscripts
        // Arithmetic expressions like `1 + 1` are not valid
        check_delete_expr(expr)?;
        // Check for undefined root variable in DELETE expression
        if let Some(root_var) = find_root_variable(expr) {
            check_name_defined(&root_var, scope).map_err(|error| error.located(expr.span))?;
        }
    }
    Ok(())
}

/// Aggregation functions are not allowed in procedure arguments. The one
/// rejection both the clause rule below and the local-callable call-site
/// validation (which judges the written call before its rewrite moves the
/// arguments into a `WITH`) raise.
pub(crate) fn reject_aggregate_call_args(args: &[Expr]) -> Result<(), EngineError> {
    if let Some(arg) = args.iter().find(|arg| contains_aggregation(arg)) {
        return Err(EngineError::semantic(
            ErrorKind::InvalidAggregation,
            "aggregation functions are not allowed in procedure call arguments".to_string(),
        )
        .located(arg.span));
    }
    Ok(())
}

/// The CallProcedure clause's expression constraints: the body of the clause
/// dispatch above, over the shared scope and path-variable sets.
fn validate_callprocedure_clause(
    cp: &relate_parser::CallProcedureClause,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    reject_aggregate_call_args(&cp.args)?;
    crate::ast::tree::walk_call_procedure_scoped(
        cp,
        scope,
        |scope, arg| check_value_position_rules(arg, "procedure arguments", scope),
        |scope, yields| {
            // Add yielded variables to scope (the effective post-alias
            // name comes from the one YieldList model), clearing any stale kind
            // when shadowing an enclosing variable in a subquery.
            scope.bind_procedure_yields(yields);
            Ok(())
        },
        |scope, where_expr| {
            check_clause_where(where_expr, scope, WhereScopeCheck::OuterBoundaryOnly)
        },
    )
}

/// The CallSubquery clause's expression constraints: the body of the clause
/// dispatch above, over the shared scope and path-variable sets.
fn validate_callsubquery_clause(
    csq: &relate_parser::CallSubqueryClause,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    // CIP-141/CIP-218: what a CALL clause exports depends on
    // its scope clause (a scope-clause `RETURN *` excludes
    // imported names per the star exclusion); delegate to the shared
    // analysis rather than assuming `RETURN *` always inherits
    // outer scope (only true for a naked `CALL { ... }`).
    let exports = crate::call_scope::call_subquery_exports(csq, &scope.name_snapshot());
    scope.bind_names(exports);
    // `REPORT STATUS AS <var>` binds `<var>` into scope
    // for every clause after the CALL (newness of the name
    // itself is checked separately by `validate_variable_types`;
    // the extraction is the one shared `status_binding`).
    if let Some(var) = crate::call_scope::status_binding(csq) {
        scope.bind_name(var.clone());
    }
    // A `DISJOINT BY` key partitions the batch's rows by
    // value, which only holds when the key is deterministic per row —
    // `randomUUID()` would put every row in its own partition (42N7B).
    if let Some(relate_parser::DisjointBy::Expressions(keys)) = csq
        .in_transactions
        .as_ref()
        .and_then(|cit| cit.disjoint.as_ref())
    {
        // The rule's own policy, stated here: the key is read whole —
        // every child edge outside nested subquery bodies — and the names are
        // the per-call entropy pair (the two samplers whose value
        // differs between two calls in one statement — `randomUUID()`
        // puts every row in its own partition).
        if let Some(key) = keys.iter().find(|key| {
            contains_call_matching(
                key,
                relate_core::is_aggregate_nondeterministic,
                SubqueryDescent::Opaque,
            )
        }) {
            return Err(EngineError::semantic(
                ErrorKind::NonDeterministicDisjointBy,
                "'DISJOINT BY' expressions must be deterministic",
            )
            .located(key.span));
        }
    }
    Ok(())
}

/// The Merge clause's expression constraints: the body of the clause
/// dispatch above, over the shared scope and path-variable sets.
fn validate_merge_clause(
    mc: &relate_parser::MergeClause,
    scope: &mut ExprScope,
) -> Result<(), EngineError> {
    reject_merge_subquery_expressions(mc)?;
    walk_write_elements(&mc.pattern.elements, WriteClause::Merge, scope)?;
    // The ON CREATE SET / ON MATCH SET checks are one rule
    // over two item lists (the clause's own two fields).
    check_set_items(&mc.on_create, scope)?;
    check_set_items(&mc.on_match, scope)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MergeExprPosition {
    PatternProperty,
    SetValue,
}

impl MergeExprPosition {
    fn is_forbidden_subquery(self, kind: &ExprKind) -> bool {
        match kind {
            ExprKind::ExistsSubquery(_)
            | ExprKind::CountSubquery(_)
            | ExprKind::CollectSubquery(_) => true,
            ExprKind::PatternComprehension(_) => matches!(self, Self::SetValue),
            _ => false,
        }
    }
}

fn check_merge_expr_for_subquery(
    expr: &Expr,
    position: MergeExprPosition,
) -> Result<(), EngineError> {
    walk_expr(expr, &mut |node| {
        if position.is_forbidden_subquery(&node.kind) {
            return Err(EngineError::semantic(
                ErrorKind::UnexpectedSyntax,
                "Subquery expressions are not allowed in a MERGE clause.".to_string(),
            )
            .located(node.span));
        }
        Ok(())
    })
}

/// 42001: a MERGE clause admits no subquery expression — neither in a
/// pattern element's property map nor in an `ON CREATE`/`ON MATCH SET` value
/// (live 2026.10: "Subquery expressions are not allowed in a MERGE clause.").
/// One walk over both value positions, so the rule cannot drift between them.
fn reject_merge_subquery_expressions(mc: &relate_parser::MergeClause) -> Result<(), EngineError> {
    for elem in &mc.pattern.elements {
        let properties = match elem {
            PatternElement::Node(np) => &np.properties,
            PatternElement::Relationship(rp) => &rp.properties,
            PatternElement::Quantified(_) => continue,
        };
        for value in properties.exprs() {
            check_merge_expr_for_subquery(value, MergeExprPosition::PatternProperty)?;
        }
    }
    for item in mc.on_create.iter().chain(&mc.on_match) {
        if let Some(value) = item.value() {
            check_merge_expr_for_subquery(value, MergeExprPosition::SetValue)?;
        }
    }
    Ok(())
}

/// The one SET-item rule, shared by a `SET` clause and MERGE's ON CREATE
/// SET / ON MATCH SET: no pattern predicate in a value, the value
/// expression's variables must be bound, and the item's target — a
/// property access's variable or a bare variable — must be too.
fn check_set_items(
    items: &[relate_parser::SetItem],
    scope: &impl NameSet,
) -> Result<(), EngineError> {
    for item in items {
        if let Some(value) = item.value() {
            super::pattern::check_no_pattern_in_value_position(value, "SET values")?;
            check_expr_vars_defined(value, scope)?;
        }
        let check_target = match &item.kind {
            relate_parser::SetItemKind::Property { target, .. } => {
                check_property_root_defined(target, scope)
            }
            relate_parser::SetItemKind::Variable { variable, .. } => {
                check_name_defined(variable, scope)
            }
            relate_parser::SetItemKind::Labels(set) => check_label_set_target(set, scope),
            relate_parser::SetItemKind::LabelsFunction { .. } => Ok(()),
        };
        check_target.map_err(|error| error.located(item.span.0))?;
    }
    Ok(())
}

/// A REMOVE item's own rules: its dynamic label/type expressions and its
/// property root must be bound (the SET policy's mirror for `REMOVE n:$(x)`).
fn validate_remove_clause(
    rc: &relate_parser::RemoveClause,
    scope: &ExprScope,
) -> Result<(), EngineError> {
    for item in &rc.items {
        let check_target = match &item.kind {
            relate_parser::RemoveItemKind::Property(prop) => {
                check_property_root_defined(prop, scope)
            }
            relate_parser::RemoveItemKind::Labels(set) => check_label_set_target(set, scope),
        };
        check_target.map_err(|error| error.located(item.span.0))?;
    }
    Ok(())
}

fn check_label_set_target(
    set: &relate_parser::LabelSet,
    scope: &impl NameSet,
) -> Result<(), EngineError> {
    check_dynamic_label_expressions(&set.labels, scope)?;
    check_name_defined(&set.variable, scope)
}

fn check_property_root_defined(
    prop: &relate_parser::PropertyAccess,
    scope: &impl NameSet,
) -> Result<(), EngineError> {
    if let Some(var_name) = find_root_variable(&prop.expr) {
        check_name_defined(&var_name, scope)?;
    }
    Ok(())
}

/// The CIP-162 dynamic label/type atom (`SET n:$(expr)`) resolves its
/// expression against the clause's scope: an unbound name is the front
/// end's `UndefinedVariable` (live 2026.10: "Variable `expr` not defined").
fn check_dynamic_label_expressions(
    labels: &[relate_parser::LabelExpr],
    scope: &impl NameSet,
) -> Result<(), EngineError> {
    for label in labels {
        if let relate_parser::LabelExpr::Dynamic(dynamic) = label {
            check_expr_vars_defined(&dynamic.expr, scope)?;
        }
    }
    Ok(())
}

/// Find the root variable name from an expression (traversing property access and subscripts).
fn find_root_variable(expr: &Expr) -> Option<SmallName> {
    match &expr.kind {
        ExprKind::Variable(v) => Some(v.clone()),
        ExprKind::Property(p) => find_root_variable(&p.expr),
        ExprKind::Subscript(s) => find_root_variable(&s.expr),
        ExprKind::Paren(inner) => find_root_variable(inner),
        ExprKind::StringInterp(parts) => interp_embeds(parts).find_map(find_root_variable),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
