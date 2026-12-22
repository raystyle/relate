//! Match-shape validation: the path-selector, REPEATABLE ELEMENTS,
//! quantified-path-pattern, shortest-path and update-clause pattern rules
//! Neo4j 2026 enforces at compile time but Relate accepted (the V1
//! harness wave's MATCH-shape cluster).
//!
//! Seven rules live here:
//!
//! - **42N34** — a path variable cannot be bound inside a quantified path
//!   pattern (`MATCH (p = (:A)--(:B))+`). CIP-28 permits the spelling; the
//!   live engine rejects it.
//! - **42I21** — a parenthesized/quantified path pattern's `WHERE` may not
//!   reference the enclosing path variable (`MATCH p = ((:A)-->+(:B) WHERE
//!   length(p) …)`), nor — under `REPEATABLE ELEMENTS`, for a selective path
//!   pattern — a variable declared by a sibling path pattern of the same
//!   graph pattern.
//! - **42N59** — under `REPEATABLE ELEMENTS`, a strict interior variable of
//!   a selective path pattern (any node/relationship variable that is not one
//!   of the path's two endpoint nodes) may not be redeclared by another path
//!   pattern of the same graph pattern.
//! - **42N56** — a `shortestPath()`/`allShortestPaths()` pattern supports no
//!   relationship properties.
//! - **42I04** — a `CREATE`/`MERGE` pattern admits neither a
//!   `shortestPath()`/`allShortestPaths()` pattern nor an explicit path mode.
//! - **42N40 / 42I08** — a `shortestPath()`/`allShortestPaths()` pattern
//!   must contain exactly one relationship, and its lower bound is 0 or 1.
//! - **42001** — a shortest-path *expression* (outside a `MATCH` clause)
//!   requires both endpoint node patterns to bind a variable.
//!
//! The parser owns the shape rules that must fire before the AST loses the
//! information (a named group under a non-selective selector, and a path /
//! sub-path variable sharing one name); see `parser::patterns`. The
//! `USING INDEX` hint rules are a separate MATCH-shape family and live in
//! [`super::index_hint`].

use crate::ident_hash::IdentHashSet;
use relate_model::{HasSpan, Span, Spanned};
use relate_names::SmallName;

use relate_error::{EngineError, ErrorKind};
use relate_parser::{
    selector_is_selective, CallSubqueryClause, Clause, Expr, ExprKind, MatchClause, MatchMode,
    NodePattern, PathSelector, PatternElement, PatternPath, RelPattern, Statement, ValueClause,
};

use crate::ast::collect::{
    collect_expr_variables, projected_names, union_chain, variable_reference_span,
    walk_expr_scoped, BinderStack, ScopedExprVisitor,
};
use crate::ast::tree::{walk_clause_expr_positions, ClauseExprPosition};
use crate::call_scope::{advance_scope, arm_seed, conditional_bodies, readd_carried, ArmBoundary};
use crate::output_vars::local_stage_output_vars;

/// The `MATCH`-shape rule battery over a single clause list (top-level empty
/// initial scope).
pub fn validate_match_shape(clauses: &[Clause]) -> Result<(), EngineError> {
    validate_match_shape_scope_free(clauses)?;
    let mut in_scope = IdentHashSet::default();
    let sticky = IdentHashSet::default();
    validate_repeatable_elements_in_clauses(clauses, &mut in_scope, &sticky)
}

/// The scope-free half of [`validate_match_shape`], applied to every statement
/// node by [`super::tree::validate_statement_tree_with_policy`]. The
/// scope-sensitive `REPEATABLE ELEMENTS` checks (42I21 / 42N59) run separately
/// through [`validate_repeatable_elements`] with the enclosing scope threaded
/// into nested bodies.
pub(crate) fn validate_match_shape_scope_free(clauses: &[Clause]) -> Result<(), EngineError> {
    for clause in clauses {
        if let Some(patterns) = crate::ast::collect::clause_patterns(clause) {
            match clause {
                Clause::Match(_) => {
                    for path in patterns {
                        reject_path_bound_in_qpp(path)?;
                        reject_own_path_variable_in_group_where(path)?;
                        reject_shortest_path_properties(path)?;
                        reject_shortest_path_function_shape(path)?;
                        reject_legacy_var_length_type_expression(path)?;
                    }
                }
                // 42I04: the update clauses accept neither a `shortestPath()` /
                // `allShortestPaths()` pattern nor an explicit path mode.
                Clause::Create(_) => reject_update_path_shape("CREATE", patterns)?,
                Clause::Merge(_) => reject_update_path_shape("MERGE", patterns)?,
                _ => {}
            }
        }
    }
    Ok(())
}

/// Scope-aware `REPEATABLE ELEMENTS` validation (42I21 / 42N59) over a whole
/// statement tree: threads previously bound variables through `VALUE`
/// definitions, `UNION` arms, `NEXT` stages, `CALL { ... }` / `CALL (vars)
/// { ... }` bodies, `WHEN`/`ELSE` conditional branches, `FOREACH` bodies, and
/// `EXISTS`/`COUNT`/`COLLECT` expression subqueries (including comprehension,
/// quantifier, and `reduce` binders).
pub(crate) fn validate_repeatable_elements(stmt: &Statement) -> Result<(), EngineError> {
    let empty = IdentHashSet::default();
    validate_repeatable_elements_in_statement(stmt, &empty, &empty)
}

fn validate_repeatable_elements_in_statement(
    stmt: &Statement,
    incoming: &IdentHashSet<SmallName>,
    sticky: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    let mut stmt_scope = incoming.clone();
    let mut stmt_sticky = sticky.clone();
    bind_value_defs_repeatable_elements(&stmt.value_defs, &mut stmt_scope, &mut stmt_sticky)?;
    for arm in union_chain(stmt) {
        let mut arm_scope = stmt_scope.clone();
        let mut arm_sticky = stmt_sticky.clone();
        bind_value_defs_repeatable_elements(&arm.arm_value_defs, &mut arm_scope, &mut arm_sticky)?;
        validate_repeatable_elements_in_clauses(&arm.clauses, &mut arm_scope, &arm_sticky)?;
    }
    if let Some(next) = stmt.next.as_deref() {
        let mut next_scope = local_stage_output_vars(stmt, &stmt_scope).unwrap_or_default();
        readd_carried(&mut next_scope, &stmt_sticky);
        validate_repeatable_elements_in_statement(next, &next_scope, &stmt_sticky)?;
    }
    Ok(())
}

fn bind_value_defs_repeatable_elements(
    value_defs: &[ValueClause],
    scope: &mut IdentHashSet<SmallName>,
    sticky: &mut IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    for vc in value_defs {
        for binding in &vc.bindings {
            let mut visitor = RepeatableElementsExprVisitor::new(scope);
            walk_expr_scoped(&binding.expr, &mut visitor)?;
        }
        for binding in &vc.bindings {
            scope.insert(binding.name.clone());
            sticky.insert(binding.name.clone());
        }
    }
    Ok(())
}

fn validate_repeatable_elements_in_clauses(
    clauses: &[Clause],
    in_scope: &mut IdentHashSet<SmallName>,
    sticky: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    for clause in clauses {
        match clause {
            Clause::Match(mc) => {
                if mc.match_mode == MatchMode::RepeatableElements {
                    reject_repeatable_elements_violations(mc, in_scope)?;
                }
                advance_scope(in_scope, clause);
                validate_clause_subqueries(clause, in_scope, in_scope)?;
            }
            Clause::With(_) => {
                let pre_scope = in_scope.clone();
                advance_scope(in_scope, clause);
                readd_carried(in_scope, sticky);
                validate_clause_subqueries(clause, &pre_scope, in_scope)?;
            }
            Clause::Return(rc) => {
                let mut view_scope = projected_names(&rc.items, in_scope);
                view_scope.extend(in_scope.iter().cloned());
                validate_clause_subqueries(clause, in_scope, &view_scope)?;
            }
            Clause::CallSubquery(csq) => {
                validate_call_subquery_repeatable_elements(csq, in_scope)?;
                advance_scope(in_scope, clause);
            }
            Clause::Conditional(cc) => {
                validate_clause_subqueries(clause, in_scope, in_scope)?;
                for body in conditional_bodies(cc) {
                    validate_repeatable_elements_in_statement(body, in_scope, sticky)?;
                }
            }
            Clause::Foreach(f) => {
                validate_clause_subqueries(clause, in_scope, in_scope)?;
                let mut body_scope = in_scope.clone();
                body_scope.insert(f.variable.clone());
                validate_repeatable_elements_in_clauses(&f.clauses, &mut body_scope, sticky)?;
            }
            _ => {
                let pre_scope = in_scope.clone();
                advance_scope(in_scope, clause);
                readd_carried(in_scope, sticky);
                validate_clause_subqueries(clause, &pre_scope, in_scope)?;
            }
        }
    }
    Ok(())
}

fn validate_call_subquery_repeatable_elements(
    csq: &CallSubqueryClause,
    caller_scope: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    let mut first_arm_scope = None;
    let mut next_sticky = IdentHashSet::default();
    for arm in union_chain(&csq.statement) {
        let seed = arm_seed(&csq.scope, &arm.clauses, caller_scope);
        let mut arm_sticky = match seed.boundary {
            ArmBoundary::Sticky => seed.names.clone(),
            ArmBoundary::ImportingWith => IdentHashSet::default(),
        };
        let mut arm_scope = seed.names;
        bind_value_defs_repeatable_elements(
            &csq.statement.value_defs,
            &mut arm_scope,
            &mut arm_sticky,
        )?;
        if first_arm_scope.is_none() {
            first_arm_scope = Some(arm_scope.clone());
            next_sticky = arm_sticky.clone();
        }
        bind_value_defs_repeatable_elements(&arm.arm_value_defs, &mut arm_scope, &mut arm_sticky)?;
        validate_repeatable_elements_in_clauses(&arm.clauses, &mut arm_scope, &arm_sticky)?;
    }
    if let Some(next) = csq.statement.next.as_deref() {
        let seed = first_arm_scope.unwrap_or_default();
        let mut next_scope = local_stage_output_vars(&csq.statement, &seed).unwrap_or_default();
        readd_carried(&mut next_scope, &next_sticky);
        validate_repeatable_elements_in_statement(next, &next_scope, &next_sticky)?;
    }
    Ok(())
}

fn validate_clause_subqueries(
    clause: &Clause,
    input_scope: &IdentHashSet<SmallName>,
    view_scope: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    walk_clause_expr_positions(clause, &mut |expr, pos| {
        let seed = match pos {
            ClauseExprPosition::Input => input_scope,
            ClauseExprPosition::View => view_scope,
        };
        let mut visitor = RepeatableElementsExprVisitor::new(seed);
        walk_expr_scoped(expr, &mut visitor)
    })
}

struct RepeatableElementsExprVisitor<'a> {
    seed: &'a IdentHashSet<SmallName>,
    binders: BinderStack,
}

impl<'a> RepeatableElementsExprVisitor<'a> {
    fn new(seed: &'a IdentHashSet<SmallName>) -> Self {
        Self {
            seed,
            binders: BinderStack::default(),
        }
    }
}

impl ScopedExprVisitor for RepeatableElementsExprVisitor<'_> {
    fn enter_expr(&mut self, _expr: &Expr) -> Result<(), EngineError> {
        Ok(())
    }

    fn bind_name(&mut self, name: &SmallName) -> Result<(), EngineError> {
        self.binders.bind(name);
        Ok(())
    }

    fn unbind_name(&mut self) -> Result<(), EngineError> {
        self.binders.unbind();
        Ok(())
    }

    fn subquery_body(&mut self, statement: &Statement) -> Result<(), EngineError> {
        let mut enclosing = self.seed.clone();
        enclosing.extend(self.binders.names().iter().cloned());
        validate_repeatable_elements_in_statement(statement, &enclosing, &enclosing)
    }
}

/// The expression-embedded half: a shortest-path expression's own shape, its
/// relationship-property rule and its bound endpoints. Rides the whole-tree
/// walk's expression visitor.
pub(crate) fn validate_shortest_path_expr_shape(expr: &Expr) -> Result<(), EngineError> {
    let ExprKind::ShortestPath(shortest) = &expr.kind else {
        return Ok(());
    };
    let path = &shortest.pattern;
    let name = shortest_path_function_name(shortest.all);
    // The expression form is located at the function call, where Neo4j
    // reports it (the path text starts after the call's `(`).
    reject_shortest_path_property_map(path, expr.span)?;
    reject_shortest_path_shape(name, path, expr.span)?;
    reject_unbound_shortest_path_endpoints(name, path)
}

/// 42N40 / 42I08: a `shortestPath()`/`allShortestPaths()` pattern contains
/// exactly one relationship, and that relationship's lower bound is 0 or 1.
/// Live Neo4j 2026.10.1 reports both as `42001` `SyntaxError`, for the
/// `MATCH` sugar and the expression form alike.
fn reject_shortest_path_function_shape(path: &Spanned<PatternPath>) -> Result<(), EngineError> {
    if !path.is_shortest_path_function {
        return Ok(());
    }
    let all = matches!(path.selector.as_ref(), Some(PathSelector::AllShortest));
    reject_shortest_path_shape(shortest_path_function_name(all), path, path.span())
}

/// The one rule body both shortest-path spellings share; `name` is the
/// function as written, for the rejection text.
fn reject_shortest_path_shape(
    name: &str,
    path: &PatternPath,
    at: Option<Span>,
) -> Result<(), EngineError> {
    let Some(rel) = single_relationship(&path.elements) else {
        return Err(EngineError::semantic(
            ErrorKind::InvalidPatternCharacter,
            format!("{name}(...) requires a pattern containing a single relationship"),
        )
        .located(at));
    };
    if rel.length.min().is_some_and(|min| min > 1) {
        return Err(EngineError::semantic(
            ErrorKind::InvalidPatternCharacter,
            format!("{name}(...) does not support a minimal length different from 0 or 1"),
        )
        .located(rel.length.min_span().or(at)));
    }
    Ok(())
}

/// The pattern's one relationship element, or `None` when it has zero or
/// more than one (a quantified element is its own rejection, but counts as
/// "not a single relationship" here).
fn single_relationship(elements: &[PatternElement]) -> Option<&RelPattern> {
    let mut found = None;
    for element in elements {
        match element {
            PatternElement::Relationship(rel) if found.is_none() => found = Some(rel),
            PatternElement::Relationship(_) | PatternElement::Quantified(_) => return None,
            PatternElement::Node(_) => {}
        }
    }
    found.map(|rel| &**rel)
}

/// The function name a shortest-path pattern was written with, for the
/// rejection text — both spellings' one name table.
fn shortest_path_function_name(all: bool) -> &'static str {
    if all {
        "allShortestPaths"
    } else {
        "shortestPath"
    }
}

/// 42001: outside a `MATCH` clause a `shortestPath()`/`allShortestPaths()`
/// expression cannot bind its endpoints — both endpoint node patterns must
/// name a variable already in scope (live Neo4j 2026.10.1).
fn reject_unbound_shortest_path_endpoints(
    name: &str,
    path: &PatternPath,
) -> Result<(), EngineError> {
    let endpoints = [
        path.elements.iter().find_map(node_of),
        path.elements.iter().rev().find_map(node_of),
    ];
    for endpoint in endpoints.into_iter().flatten() {
        if endpoint.variable.is_none() {
            return Err(unbound_shortest_path_endpoint(name).located(endpoint.span()));
        }
    }
    Ok(())
}

/// One pattern element's node pattern, if it is one.
fn node_of(element: &PatternElement) -> Option<&Spanned<NodePattern>> {
    match element {
        PatternElement::Node(node) => Some(node),
        PatternElement::Relationship(_) | PatternElement::Quantified(_) => None,
    }
}

/// The one 42001 text for an endpoint a shortest-path expression cannot
/// bind; `name` is the written function name (live echoes it, "A
/// allShortestPaths(...) …" included).
fn unbound_shortest_path_endpoint(name: &str) -> EngineError {
    EngineError::semantic(
        ErrorKind::InvalidPatternCharacter,
        format!("A {name}(...) requires bound nodes when not part of a MATCH clause."),
    )
}

/// 42I04: `shortestPath()`/`allShortestPaths()` and explicit path modes are
/// MATCH-only pattern shapes — Neo4j rejects them in a `CREATE`/`MERGE`
/// pattern ("'…' cannot be used in a MERGE clause").
fn reject_update_path_shape(
    clause: &str,
    patterns: &[Spanned<PatternPath>],
) -> Result<(), EngineError> {
    for path in patterns {
        if path.is_shortest_path_function {
            return Err(EngineError::semantic(
                ErrorKind::InvalidPatternCharacter,
                format!(
                    "invalid expression: 'shortestPath()/allShortestPaths()' cannot be used in a {clause} clause"
                ),
            )
            .located(path.span()));
        }
        if let Some(mode) = &path.mode {
            return Err(EngineError::semantic(
                ErrorKind::InvalidPatternCharacter,
                format!(
                    "invalid expression: '{}' cannot be used in a {clause} clause",
                    mode.keyword()
                ),
            )
            .located(path.span()));
        }
        // A path selector is MATCH-only (live 2026.10: `CREATE ANY (a)-[:R]->(b)`
        // reports 42001 "Path selectors such as `ANY 1 PATHS` cannot be used
        // in a CREATE clause, but only in a MATCH clause").
        if path.selector.is_some() {
            return Err(EngineError::semantic(
                ErrorKind::InvalidPatternCharacter,
                format!(
                    "invalid expression: path selectors such as `ANY 1 PATHS` cannot be used in a {clause} clause, but only in a MATCH clause"
                ),
            )
            .located(path.span()));
        }
    }
    Ok(())
}

/// A legacy bracket-syntax variable-length relationship (`[r*1..5]`,
/// `[:!A*]`) admits neither a GPM relationship-type expression nor an
/// inline `WHERE` — live 2026.10 rejects both with 42001
/// ("Variable length relationships must not use relationship type
/// expressions." / "Relationship pattern predicates are not supported for
/// variable-length relationships."). The GPM postfix form
/// (`-[r WHERE …]->{1,5}`, `()-[:!A&!B]->*()`) carries `quantified` and is
/// the legal spelling of the same shape.
fn reject_legacy_var_length_type_expression(path: &PatternPath) -> Result<(), EngineError> {
    fn walk(elements: &[PatternElement]) -> Result<(), EngineError> {
        for element in elements {
            match element {
                PatternElement::Relationship(rp)
                    if matches!(rp.length, relate_parser::RelLength::VarLen { .. }) =>
                {
                    if let Some(expr) = rp
                        .type_expr
                        .as_ref()
                        .filter(|expr| expr.contains_not_or_wildcard())
                    {
                        return Err(EngineError::semantic(
                            ErrorKind::InvalidPatternCharacter,
                            "Variable length relationships must not use relationship type expressions."
                                .to_string(),
                        )
                        .located(expr.span()));
                    }
                    if let Some(predicate) = &rp.where_expr {
                        return Err(EngineError::semantic(
                            ErrorKind::InvalidPatternCharacter,
                            "Relationship pattern predicates are not supported for variable-length relationships."
                                .to_string(),
                        )
                        .located(predicate.span()));
                    }
                }
                PatternElement::Quantified(quantified) => walk(&quantified.elements)?,
                _ => {}
            }
        }
        Ok(())
    }
    walk(&path.elements)
}

/// 42N56: `shortestPath()`/`allShortestPaths()` patterns support no
/// relationship properties ("Properties are not supported in the
/// shortestPath() function"). The `MATCH`-clause half's gated entry.
fn reject_shortest_path_properties(path: &Spanned<PatternPath>) -> Result<(), EngineError> {
    if !path.is_shortest_path_function {
        return Ok(());
    }
    reject_shortest_path_property_map(path, path.span())
}

/// The one property-rule body both shortest-path spellings share.
fn reject_shortest_path_property_map(
    path: &PatternPath,
    at: Option<Span>,
) -> Result<(), EngineError> {
    let has_properties = path.elements.iter().any(|element| match element {
        PatternElement::Relationship(rel) => rel.properties.is_present(),
        PatternElement::Node(_) | PatternElement::Quantified(_) => false,
    });
    if has_properties {
        return Err(EngineError::semantic(
            ErrorKind::InvalidPatternCharacter,
            "unsupported use of properties: properties are not supported in the shortestPath() function"
                .to_string(),
        )
        .located(at));
    }
    Ok(())
}

/// 42N34: a quantified path pattern may not also bind a path variable
/// (`MATCH ANY SHORTEST (p = (:A)--(:B))+`).
///
/// Scoped to a path pattern with an explicit selector: the CIP-28/CIP-40
/// stretch corpus — the spec harness's `cip-eval` suite (ADR-0520) —
/// deliberately exercises the plain named-QPP form
/// (`MATCH (p = (:A)-[:S]->(:B))+`, documented there as a GPM-only
/// feature current Neo4j does not implement), and those scenarios must
/// keep passing. Neo4j rejects the no-selector form too; this is a
/// stretch-floor deviation the harness reports (the retired in-repo
/// `cip-eval` baseline used to pin it).
fn reject_path_bound_in_qpp(path: &PatternPath) -> Result<(), EngineError> {
    if path.selector.is_none() {
        return Ok(());
    }
    let bound = path.elements.iter().find_map(|element| match element {
        PatternElement::Quantified(qpp) => qpp.subpath_variable.as_ref().map(|name| (name, qpp)),
        PatternElement::Node(_) | PatternElement::Relationship(_) => None,
    });
    match bound {
        Some((name, qpp)) => Err(EngineError::semantic(
            ErrorKind::SyntaxError,
            format!(
                "path bound in quantified path pattern: path cannot be bound in a quantified path pattern (`{name}`)"
            ),
        )
        .located(qpp.body_span.0)),
        None => Ok(()),
    }
}

/// 42I21: a parenthesized path pattern's trailing `WHERE` is evaluated
/// inside the group, so it may not reference the path variable the enclosing
/// pattern binds (`MATCH p = ((:A)-->+(:B) WHERE length(p) …)`).
fn reject_own_path_variable_in_group_where(path: &Spanned<PatternPath>) -> Result<(), EngineError> {
    let Some(where_expr) = &path.where_expr else {
        return Ok(());
    };
    let mut referenced = IdentHashSet::default();
    collect_expr_variables(where_expr, &mut referenced);
    for name in path.path_names() {
        if !referenced.contains(name) {
            continue;
        }
        // The group's *own* sub-path name is bound inside the group, so
        // reading it there is legal (`ANY SHORTEST (q = (…) WHERE length(q) …)`).
        // Only the enclosing path variable, declared outside the group, is
        // out of scope inside it (42I21).
        if path.subpath_variable.as_ref() == Some(name) {
            continue;
        }
        return Err(name
            .with_str(|text| out_of_scope_group_reference(text, ErrorKind::SyntaxError))
            .located(path.span()));
    }
    Ok(())
}

/// The one 42I21 rejection text. The two sites keep distinct kinds on
/// purpose: a reference to the *enclosing* path variable is a plain
/// `SyntaxError` (the general 42I21 shape), while a reference to a sibling
/// path pattern's variable is the selective-path-pattern dependency rule
/// (`InvalidSelectivePathPatternDependency`), whose own TCK-aligned kind
/// predates this battery.
fn out_of_scope_group_reference(name: &str, kind: ErrorKind) -> EngineError {
    EngineError::semantic(
        kind,
        format!(
            "invalid reference to variable out of scope: not allowed to reference `{name}` from within a parenthesized/quantified path pattern in the same graph pattern"
        ),
    )
}

/// The REPEATABLE ELEMENTS redeclaration battery, over one `declared`
/// index and one "fewer than two paths" guard:
///
/// - **42I21** — a selective path pattern's group predicate may not
///   reference a variable newly declared by another path pattern of the same
///   graph pattern (variables already bound by a prior clause, or declared by
///   the selective path pattern itself, are allowed);
/// - **42N59** — a newly introduced strict interior variable of a selective
///   path pattern may not be redeclared by another path pattern of the same
///   graph pattern (variables already bound by a prior clause, or also bound
///   as a boundary node of the same selective path pattern, are allowed).
fn reject_repeatable_elements_violations(
    mc: &MatchClause,
    previously_bound: &IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    if mc.pattern.len() < 2 {
        return Ok(());
    }
    let declared: Vec<IdentHashSet<SmallName>> =
        mc.pattern.iter().map(|p| declared_names(p)).collect();
    for (index, path) in mc.pattern.iter().enumerate() {
        if !selector_is_selective(path.selector.as_ref()) {
            continue;
        }
        // 42I21 first: the predicate's reads are the narrower question.
        // References to the selective pattern's own variables (e.g. a shared
        // boundary node) and to variables bound in a prior clause are legal.
        let mut referenced = IdentHashSet::default();
        group_where_refs(path, &mut referenced);
        referenced.retain(|name| !declared[index].contains(name));
        if let Some(name) = sibling_hit(&declared, index, &referenced, previously_bound) {
            return Err(name
                .with_str(|text| {
                    out_of_scope_group_reference(
                        text,
                        ErrorKind::InvalidSelectivePathPatternDependency,
                    )
                })
                .located(group_where_reference(path, name)));
        }
        // 42N59: a newly introduced strict interior variable redeclared by a sibling.
        let interior = interior_names(path);
        if let Some(name) = sibling_hit(&declared, index, &interior, previously_bound) {
            return Err(EngineError::semantic(
                ErrorKind::VariableAlreadyDefined,
                format!("variable `{name}` already declared"),
            )
            .located(last_declaration(&mc.pattern, name)));
        }
    }
    Ok(())
}

/// Where `name` is declared last in the graph pattern: the redeclaration a
/// reader of the statement meets second, which is where Neo4j reports it.
fn last_declaration(paths: &[Spanned<PatternPath>], name: &SmallName) -> Option<Span> {
    fn collect(elements: &[PatternElement], name: &SmallName, out: &mut Vec<Span>) {
        for element in elements {
            match element {
                PatternElement::Node(node) if node.variable.as_ref() == Some(name) => {
                    out.extend(node.variable_span.0);
                }
                PatternElement::Relationship(rel) if rel.variable.as_ref() == Some(name) => {
                    out.extend(rel.variable_span.0);
                }
                PatternElement::Quantified(qpp) => collect(&qpp.elements, name, out),
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    for path in paths {
        collect(&path.elements, name, &mut found);
    }
    found.into_iter().max_by_key(|span| span.start())
}

/// The first name (in sorted order, so the rejection is deterministic) that
/// path `index`'s `names` shares with any *other* path's declarations and
/// that is not already bound in `previously_bound`.
fn sibling_hit<'a>(
    declared: &'a [IdentHashSet<SmallName>],
    index: usize,
    names: &'a IdentHashSet<SmallName>,
    previously_bound: &IdentHashSet<SmallName>,
) -> Option<&'a SmallName> {
    declared
        .iter()
        .enumerate()
        .filter(|(other_index, _)| *other_index != index)
        .filter_map(|(_, other)| {
            names
                .intersection(other)
                .filter(|name| !previously_bound.contains(*name))
                .min()
        })
        .min()
}

/// Every variable name a path pattern declares: its element variables
/// (including a quantified group's operand variables and sub-path name) plus
/// its own path names.
fn declared_names(path: &PatternPath) -> IdentHashSet<SmallName> {
    let mut names = IdentHashSet::default();
    for element in &path.elements {
        crate::ast::collect::collect_pattern_element_vars(element, &mut names);
    }
    names.extend(path.path_names().cloned());
    names
}

/// The strict interior variables of a path pattern: every node/relationship
/// variable that is not also bound by the path's first or last (boundary)
/// node pattern. A variable appearing both in the interior and at a boundary
/// (e.g. `(a)-->{1,32}(y)-->(y)`) is a boundary variable, not strictly
/// interior. A relationship variable is always interior; a quantified
/// group's operand variables are collected too (its own sub-path name is
/// 42N34).
fn interior_names(path: &PatternPath) -> IdentHashSet<SmallName> {
    let mut boundary = IdentHashSet::default();
    for endpoint in [path.elements.first(), path.elements.last()]
        .into_iter()
        .flatten()
    {
        if let PatternElement::Node(node) = endpoint {
            if let Some(name) = &node.variable {
                boundary.insert(name.clone());
            }
        }
    }
    let mut names = IdentHashSet::default();
    for element in &path.elements {
        match element {
            PatternElement::Node(node) => {
                if let Some(name) = &node.variable {
                    names.insert(name.clone());
                }
            }
            PatternElement::Relationship(rel) => {
                if let Some(name) = &rel.variable {
                    names.insert(name.clone());
                }
            }
            PatternElement::Quantified(qpp) => {
                for inner in &qpp.elements {
                    crate::ast::collect::collect_pattern_element_vars(inner, &mut names);
                }
            }
        }
    }
    names.retain(|name| !boundary.contains(name));
    names
}

/// Where a path pattern's group predicates first read `name`.
fn group_where_reference(path: &PatternPath, name: &SmallName) -> Option<Span> {
    path.where_expr
        .iter()
        .chain(path.elements.iter().filter_map(|element| match element {
            PatternElement::Quantified(qpp) => qpp.where_expr.as_ref(),
            _ => None,
        }))
        .find_map(|where_expr| variable_reference_span(where_expr, name))
}

/// The variables referenced by a path pattern's group predicates: the
/// pattern's own trailing `WHERE` plus every quantified group's `WHERE`.
fn group_where_refs(path: &PatternPath, out: &mut IdentHashSet<SmallName>) {
    if let Some(where_expr) = &path.where_expr {
        collect_expr_variables(where_expr, out);
    }
    for element in &path.elements {
        if let PatternElement::Quantified(qpp) = element {
            if let Some(where_expr) = &qpp.where_expr {
                collect_expr_variables(where_expr, out);
            }
        }
    }
}

#[cfg(test)]
#[path = "match_shape_tests.rs"]
mod tests;
