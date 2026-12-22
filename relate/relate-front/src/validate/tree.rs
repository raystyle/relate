//! The whole-tree validation battery: the structural statement and expression
//! walk applying every scope-free semantic validator to a statement and to every
//! nested statement it contains (UNION arms, NEXT stages, `CALL { }` / `WHEN` /
//! `ELSE` bodies, FOREACH bodies, and `EXISTS`/`COUNT`/`COLLECT` subqueries).

use relate_error::{EngineError, ErrorKind};
use relate_model::HasSpan;
use relate_parser::{Clause, ExprKind, MatchMode, PreambleMode, Statement};

use super::call_sites;
use super::dynamic;
use super::options_keys;
use super::show;
use super::CallSite;
use super::{
    validate_clause_slots, validate_create_self_reference_conservative,
    validate_expr_param_property_shorthand, validate_expr_traversal_bounds,
    validate_expression_body, validate_expression_slots, validate_foreach_body,
    validate_index_hints, validate_limit_skip, validate_match_shape_scope_free,
    validate_nesting_depth, validate_next_no_admin_commands, validate_order_by_aggregation,
    validate_param_property_shorthand, validate_projection_names, validate_relationship_uniqueness,
    validate_repeatable_elements, validate_search_clauses, validate_set_map_sources,
    validate_set_remove_label_no_any, validate_shortest_path_expr_shape,
    validate_shortest_path_mixing, validate_show_output_uniqueness, validate_statement_shape,
    validate_static_call_types, validate_static_operator_types, validate_traversal_bounds,
    validate_union_columns, validate_use_placement, ExpressionBody, StatementPolicy,
    ValidateOptions,
};
use crate::ast::stmt_ref::StmtRef;
use crate::ast::tree::walk_statement_tree_with_operands;

/// Run the ADR-0257 depth guard and then every scope-free semantic
/// validator on `stmt` *and* on every nested statement it contains (UNION
/// arms, NEXT stages, `CALL { }` / `WHEN` / `ELSE` bodies, FOREACH bodies,
/// and `EXISTS`/`COUNT`/`COLLECT` subquery bodies), so an over-nested query
/// is a typed error before lowering recurses and a rule violation cannot
/// hide inside nesting (LABS-70/LABS-81: `CALL { RETURN 1 LIMIT -1 }` used
/// to lower while its top-level equivalent was rejected).
///
/// Two cheap passes over the borrowed tree. Pass 1 is
/// [`validate_nesting_depth`] over the whole tree (cumulative entry-depth
/// semantics, early exit at the limit + 1). Pass 2 is the battery walk. The
/// split exists because the battery's statement visitor fires *before* its
/// own walk descends into that statement's expressions, and some battery
/// validators still walk expressions by hand — the grouping-key-aware
/// ORDER BY aggregation check (`aggregation::order_by::check_ob_agg_sub_exprs` /
/// `validate_ob_non_agg_part`), the list-comprehension aggregation check
/// (`aggregation::comprehension::check_list_comp_aggregation`), and the focused
/// static-types helpers (`page_bounds::expr_references_variables`,
/// `static_arithmetic::predicate_applies_arithmetic_to_var`, `expr_is_bare_var`,
/// `list_literal_all_non_numeric`) — with a descent keyed on grouping keys
/// and comprehension boundaries rather than plain child structure, so they
/// cannot ride the self-capping walker. Running the depth pass first means
/// each of them only ever runs on an expression tree already known to be
/// within [`crate::validate::MAX_NESTING_DEPTH`], and the guard's early exit means those
/// hand-recursion frames stack on zero live walk frames — the same
/// native-frame bound the historical depth-guard-first ordering gave.
///
/// The validator set applied per statement is deliberately limited to
/// validators whose checks are decided by the statement's own text:
/// clause-local rules (LIMIT/SKIP shape, static literal operator types,
/// duplicate column names, ORDER BY/list-comprehension aggregation,
/// relationship uniqueness, `$param` property-map shorthand placement),
/// per-body composition rules (USE placement, NEXT-chain admin commands,
/// UNION column shapes, SEARCH-clause rules, SHOW output uniqueness),
/// plus the EXISTS/COUNT body composition rules
/// ([`validate_expression_body`], the COUNT-subquery UNION shape rules
/// among them), which ride the walk's *expression* visitor — the one
/// place the battery can see which subquery kind a body belongs to
/// (`StmtRef` cannot tell a COUNT body from an EXISTS or COLLECT one, and
/// the rule set differs by kind). The
/// SEARCH inner-WHERE shape check runs at the lowering boundary instead
/// (`crate::search_filter`, the one grammar walk). Scope-tracking
/// validators (`validate_variable_types`, `validate_expression_constraints`,
/// `validate_aggregation_semantics`, `validate_show_column_names`, the SHOW
/// composability pair) need the enclosing body sequence — and, for a nested
/// body, the correlated outer bindings they cannot see — so they stay
/// top-level-only (FOREACH bodies, which share the enclosing scope, are
/// reached by `validate_variable_types`'s own recursion instead). Every
/// preview gate is off here: the lowering boundary passes the store's
/// resolved set.
pub fn validate_statement_tree(stmt: &Statement) -> Result<(), EngineError> {
    validate_statement_tree_with_policy(
        stmt,
        StatementPolicy::default(),
        ValidateOptions::default(),
    )
    .map(|_| ())
}

/// [`validate_statement_tree`] with the store's resolved traversal-depth
/// admission limit (LABS-610): every explicit hop bound in the statement
/// tree, at any nesting depth, is checked against `max_traversal_depth`.
pub fn validate_statement_tree_with_limits(
    stmt: &Statement,
    max_traversal_depth: u32,
) -> Result<(), EngineError> {
    validate_statement_tree_with_policy(
        stmt,
        StatementPolicy::unsafened(max_traversal_depth),
        ValidateOptions::default(),
    )
    .map(|_| ())
}

/// A statement body nested in a clause or an expression, by the rule set it
/// takes.
#[derive(Clone, Copy)]
enum NestedBody {
    CallSubquery { scoped: bool },
    ConditionalArm,
    Expression(ExpressionBody),
    Collect,
}

/// The rules every nested body owns, named once — the one decision of which
/// apply where: 42I39's shortest-path mixing in every subquery body, the
/// EXISTS/COUNT composition rules ([`validate_expression_body`], COUNT's
/// UNION-shape rules among them), and the call-site rules at the
/// body's call site (a `CALL { … }` body or `WHEN`/`ELSE` arm at `Body`, an
/// `EXISTS`/`COUNT`/`COLLECT` body at `Expression`). A `WHEN`/`ELSE` arm is
/// a conditional's branch, not a subquery, so the subquery-body rules do
/// not apply to it.
///
/// The CALL clause arm, the conditional arm and the expression-subquery arm
/// all route through this. (A full fix would carry the body role on the
/// statement walk and apply the rules in `validate_statement_node`; this
/// narrower shape leaves the walk untouched while keeping one rule home.)
fn validate_nested_body(body: &Statement, kind: NestedBody) -> Result<(), EngineError> {
    let rules = kind.rules();
    if let Some(expression) = rules.expression {
        validate_expression_body(body, expression)
            .map_err(|error| error.located(body.clauses.last().and_then(|clause| clause.span())))?;
    }
    if rules.subquery {
        validate_shortest_path_mixing(body)?;
    }
    call_sites::validate_statement_call_sites(body, rules.site)?;
    if rules.show_composability {
        show::validate_nested_show_composability(body)?;
    }
    Ok(())
}

/// The rule set one nested-body kind takes — decided by one exhaustive
/// match ([`NestedBody::rules`]), so a new kind cannot be half-classified.
struct NestedBodyRules {
    /// The EXISTS/COUNT composition rules, for the kind that carries them.
    expression: Option<ExpressionBody>,
    /// A subquery's body (not a conditional's branch): 42I39's mixing rule.
    subquery: bool,
    /// The call site the body's call-site rules run at.
    site: CallSite,
    /// A scoped `CALL (…) { … }` body is never a canonical standalone
    /// SHOW/TERMINATE statement, so nested SHOW composability applies (a
    /// naked `CALL { … }` body keeps legacy standalone leniency, and
    /// `WHEN`/`ELSE` / expression subqueries are not standalone SHOW
    /// containers).
    show_composability: bool,
}

impl NestedBody {
    fn rules(self) -> NestedBodyRules {
        match self {
            NestedBody::CallSubquery { scoped } => NestedBodyRules {
                expression: None,
                subquery: true,
                site: CallSite::Body,
                show_composability: scoped,
            },
            NestedBody::ConditionalArm => NestedBodyRules {
                expression: None,
                subquery: false,
                site: CallSite::Body,
                show_composability: false,
            },
            NestedBody::Expression(expression) => NestedBodyRules {
                expression: Some(expression),
                subquery: true,
                site: CallSite::Expression,
                show_composability: false,
            },
            NestedBody::Collect => NestedBodyRules {
                expression: None,
                subquery: true,
                site: CallSite::Expression,
                show_composability: false,
            },
        }
    }
}

/// Parse `query` and run the production validation battery — the shared
/// scaffold of the end-to-end validation tests.
#[cfg(test)]
pub(crate) fn parse_and_validate_tree(query: &str) -> Result<(), String> {
    let stmt = relate_parser::parse(query).map_err(|error| error.to_string())?;
    validate_statement_tree(&stmt).map_err(|error| error.to_string())
}

/// The statement-wide syntactic features observed during
/// [`validate_statement_tree_with_policy`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct StmtFeatures {
    pub has_show: bool,
    pub has_dynamic_operand: bool,
}

/// The one implementation behind the entry points: the LABS-610
/// traversal-depth admission limit and the LABS-680 safe-mode shape rules
/// ride the same battery. Crate-internal (every caller is inside
/// `relate-front`); the historical public entries
/// (`validate_statement_tree`) remain the public surface. `options`
/// carries the store's resolved dialect: the boolean-position policy reads
/// its preview set to tell a gated name the admission gate will refuse
/// from an admitted one.
pub(crate) fn validate_statement_tree_with_policy(
    stmt: &Statement,
    policy: StatementPolicy,
    options: ValidateOptions,
) -> Result<StmtFeatures, EngineError> {
    // An `EXPLAIN` statement executes nothing, so the safe-mode shape rules
    // (which refuse shapes that *run* badly) do not apply to it; `PROFILE`
    // runs the statement and stays checked. The typed preamble decides, never
    // the statement's text.
    let policy = StatementPolicy {
        safe_mode: policy.safe_mode && stmt.preamble != PreambleMode::Explain,
        ..policy
    };
    validate_nesting_depth(stmt)?;
    // The CALL call-site rules apply to the top-level statement's parts here,
    // and to every nested body at its own site below: a `CALL { … }` body
    // and a `WHEN`/`ELSE` arm at `Body`, an `EXISTS`/`COUNT`/`COLLECT` body
    // at `Expression`.
    call_sites::validate_statement_call_sites(stmt, CallSite::of_statement(stmt))?;
    // LABS-709: constant dynamic property-key/label operands are rejected
    // here, before execution, so a bad constant cannot hide behind a
    // zero-row MATCH. The walk owns the operand positions and fires the
    // visit during the clause descent — after the statement battery above,
    // so the historical first-error precedence is unchanged.
    let mut features = StmtFeatures::default();
    let mut has_repeatable_elements = false;
    walk_statement_tree_with_operands(
        stmt,
        &mut |node| {
            features.has_show |= validate_statement_node(node, &policy, options)?;
            has_repeatable_elements |= node.clauses().iter().any(|clause| {
                matches!(clause, Clause::Match(mc) if mc.match_mode == MatchMode::RepeatableElements)
            });
            Ok(())
        },
        // A subquery body is its own statement, so `validate_statement_node`
        // cannot tell it from a top-level one; the 42I39 mixing rule applies
        // only inside those bodies; separate top-level MATCH clauses stay
        // legal.
        &mut |clause| match clause {
            Clause::CallSubquery(csq) => validate_nested_body(
                &csq.statement,
                NestedBody::CallSubquery {
                    scoped: csq.scope.has_scope_clause(),
                },
            ),
            Clause::Conditional(conditional) => conditional
                .branches
                .iter()
                .map(|branch| &branch.body)
                .chain(conditional.else_body.as_ref())
                .try_for_each(|body| validate_nested_body(body, NestedBody::ConditionalArm)),
            _ => Ok(()),
        },
        &mut |expr| {
            validate_expr_traversal_bounds(expr, policy.max_traversal_depth)?;
            // The expression-embedded pattern shapes: a shortest-path
            // expression's own shape and its bound endpoints.
            validate_shortest_path_expr_shape(expr)?;
            // The expression half of the CREATE-only whole-map parameter
            // shorthand: a pattern an expression carries is a MATCH
            // pattern, so the shorthand rejects in it exactly as in a
            // MATCH clause's own pattern.
            validate_expr_param_property_shorthand(expr)?;
            // The expression-node half of the non-aggregating-position
            // policy (comprehension/quantifier/reduce slots): the walk
            // visits every expression of every clause at every depth, so a
            // CREATE/MERGE/SET/CALL position is covered without a second
            // clause enumeration.
            validate_expression_slots(expr)?;
            // The same body rule set the CALL arm applies: EXISTS and COUNT
            // carry the expression-body composition rules (COUNT alone the
            // UNION-shape pair), and every body gets the mixing check.
            match &expr.kind {
                ExprKind::CountSubquery(cs) => validate_nested_body(
                    &cs.statement,
                    NestedBody::Expression(ExpressionBody::Count),
                ),
                ExprKind::ExistsSubquery(cs) => validate_nested_body(
                    &cs.statement,
                    NestedBody::Expression(ExpressionBody::Exists),
                ),
                ExprKind::CollectSubquery(cs) => {
                    validate_nested_body(&cs.statement, NestedBody::Collect)
                }
                _ => Ok(()),
            }
        },
        &mut |expr, token| {
            features.has_dynamic_operand = true;
            dynamic::validate_operand(expr, token)
        },
    )?;
    if has_repeatable_elements {
        validate_repeatable_elements(stmt)?;
    }
    Ok(features)
}

/// The per-statement battery applied by [`validate_statement_tree`]; see its
/// doc comment for the inclusion rule. Order preserves the historical
/// top-level relative order of these passes. `stmt` is a borrowed
/// [`StmtRef`]: a real statement of the AST, or a FOREACH body's clause
/// list (which has no UNION/NEXT chain of its own, so the chain-aware
/// validators see `None` there exactly as they did for the synthetic
/// statement the walk used to fabricate). Chain links arrive as
/// [`StmtRef::UnionArm`]/[`StmtRef::NextStage`] so the chain-aware
/// validators run their whole-chain scan at the chain's head only — the
/// walk visits every link, and a non-head link's suffix re-scan was
/// redundant (and quadratic on long chains).
fn validate_statement_node(
    stmt: StmtRef<'_>,
    policy: &StatementPolicy,
    options: ValidateOptions,
) -> Result<bool, EngineError> {
    let clauses = stmt.clauses();
    let has_show = clauses.iter().any(crate::show_columns::is_catalog_clause);
    validate_show_output_uniqueness(clauses)?;
    options_keys::validate_options_keys(clauses)?;
    validate_param_property_shorthand(clauses)?;
    // 42I58 (Cypher 25): a CREATE clause may not reference an entity it
    // creates from a property definition in the same clause. This battery
    // reaches nested bodies without their correlated outer bindings, so it
    // applies the conservative tier (only unambiguous declarations count
    // as created); the scope-tracking pass
    // (`validate_variable_types`) re-runs the rule with the exact enclosing
    // names at the top level and in `FOREACH` bodies. The bodies only this
    // battery reaches (`CALL { }`, UNION arms, `NEXT` stages) keep the
    // under-approximation ADR-0513 §Consequences records.
    validate_create_self_reference_conservative(clauses)?;
    validate_relationship_uniqueness(clauses)?;
    validate_order_by_aggregation(clauses)?;
    validate_projection_names(clauses)?;
    validate_use_placement(stmt)?;
    validate_next_no_admin_commands(stmt)?;
    validate_search_clauses(clauses)?;
    // The call-argument rules before the operator rules: semantic
    // analysis types an operand bottom-up, so a call's own arity or
    // argument rejection is the reference engine's first answer, ahead of
    // the boolean position the call's declared return then fails. Each
    // entry covers its rule's two expression sources — the VALUE
    // definitions and the clauses — in this one order, so the pairing is
    // the rules' own, never the battery's.
    validate_static_call_types(stmt, options.preview)?;
    validate_static_operator_types(stmt, options.preview)?;
    validate_limit_skip(clauses)?;
    validate_union_columns(stmt)?;
    validate_clause_slots(stmt)?;
    // LABS-610: appended so every historical validator keeps its
    // first-error precedence. The expression-embedded half (pattern
    // predicates, pattern comprehensions, `shortestPath()`) rides the
    // whole-tree walk's expression visitor instead.
    validate_traversal_bounds(clauses, policy.max_traversal_depth)?;
    // V1 harness wave: the scope-free MATCH-shape rules Neo4j rejects at
    // compile time (path-selector / quantified path patterns). The
    // scope-sensitive REPEATABLE ELEMENTS rules (42I21 / 42N59) run once at
    // the statement level with enclosing scope threaded into nested bodies.
    validate_match_shape_scope_free(clauses)?;
    validate_index_hints(clauses)?;
    // 42N71: a statement body that is nothing but `USE` clauses is
    // incomplete (`RETURN EXISTS { USE neo4j }`, a bare `USE neo4j`).
    reject_use_only_statement(clauses)?;
    reject_misplaced_conclusion(clauses)?;
    // LABS-680 (ADR-0477): the safe-mode shape rules ride the same
    // per-statement battery, so every nested body — UNION arms, NEXT
    // stages, CALL/WHEN/ELSE/FOREACH bodies, and expression-embedded
    // subqueries — is checked. A no-op when safe mode is off.
    validate_statement_shape(clauses, policy.safe_mode, &policy.unique_node_keys)?;
    // Last, so a body violating two rules keeps the historical first error:
    // before this rule existed, the battery's earlier validators fired and
    // the RETURN-in-FOREACH rejection happened only at execution. A FOREACH
    // body arrives as the walk's borrowed `StmtRef::Body` (the only
    // clause-list body); a RETURN anywhere else is a projection.
    if let StmtRef::Body(foreach_clauses) = stmt {
        validate_foreach_body(foreach_clauses)?;
    }
    // CIP-156's no-`$any()` rule for SET/REMOVE label lists (live 2026.10:
    // a parse-time 42I06 rejection regardless of rows), appended after the
    // battery's documented last validator — the rule fired at execution
    // until REL8-2596's null-target payload skip made its per-row home
    // data-dependent.
    validate_set_remove_label_no_any(clauses)?;
    // The map-form SET source rule (live 2026.10: a plan-time 22NB1
    // rejection regardless of rows or target nullity), appended last so
    // every earlier validator keeps its first-error precedence.
    validate_set_map_sources(clauses)?;
    Ok(has_show)
}

/// `RETURN` and `FINISH` conclude their query: only routing (`USE`) clauses
/// may follow one. The planner enforces the same rule on the lowered IR as a
/// backstop; checking it here reports it where the clause is written.
fn reject_misplaced_conclusion(clauses: &[Clause]) -> Result<(), EngineError> {
    for (index, clause) in clauses.iter().enumerate() {
        if !matches!(clause, Clause::Return(_) | Clause::Finish(_)) {
            continue;
        }
        if clauses[index + 1..]
            .iter()
            .all(|later| matches!(later, Clause::Use(_)))
        {
            continue;
        }
        return Err(EngineError::semantic(
            ErrorKind::InvalidClauseComposition,
            format!("{} must terminate its query", clause.keyword()),
        )
        .located(clause.span()));
    }
    Ok(())
}

/// 42N71 (incomplete query): a statement body consisting of nothing but
/// `USE` clauses cannot stand as a query (`RETURN EXISTS { USE neo4j }`, a
/// bare top-level `USE neo4j`). Neo4j's rule is that the query must conclude
/// with a RETURN, a FINISH, an update clause, a unit subquery call, or a
/// procedure call; a leading `USE` is legal, an only-`USE` body is not. The
/// EXISTS/COUNT/COLLECT- and CALL-subquery bodies all arrive here as their
/// own statement node, so one check covers every surface.
fn reject_use_only_statement(clauses: &[Clause]) -> Result<(), EngineError> {
    if let Some(last) = clauses.last() {
        if clauses
            .iter()
            .all(|clause| matches!(clause, Clause::Use(_)))
        {
            return Err(EngineError::semantic(
                ErrorKind::IncompleteQuery,
                format!(
                    "incomplete query: a query cannot conclude with {}; it must conclude with a RETURN clause, a FINISH clause, an update clause, a unit subquery call, or a procedure call",
                    last.keyword()
                ),
            )
            .located(last.span()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_use_only_rejection_names_the_concluding_clause() {
        // The 42N71 rejection derives the offending clause's keyword from
        // the one parser table instead of hand-writing it (the CALL half is
        // pinned beside the call-site rules).
        let stmt = relate_parser::parse("USE neo4j").unwrap();
        let err = reject_use_only_statement(&stmt.clauses).unwrap_err();
        assert!(
            err.to_string().contains("cannot conclude with USE"),
            "{err}"
        );
    }
}
