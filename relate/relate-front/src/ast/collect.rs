//! The generic AST collectors every pass builds on: the variable and
//! pattern collectors, the SEARCH score-variable and distance-metric
//! lookups, the shared expression-scope check pair
//! (`check_expr_vars_defined`/`check_name_defined`), the scope-aware
//! expression walker (`walk_expr_scoped`) and the UNION-chain
//! enumeration. They live below `validate`, `call_scope`,
//! `local_callables` and `lower` (all of which consume them downward) so
//! none of them owns another's helper. The projection-item naming rule
//! the collectors feed lives in [`super::naming`]; aggregation-specific
//! vocabulary (`contains_aggregation`, the alias table) lives in
//! [`crate::agg`] instead, beside the names it tests.

use relate_model::{HasSpan, Span, Spanned};
use relate_names::SmallName;

use crate::ident_hash::IdentHashSet;

use relate_error::EngineError;
use relate_parser::{Clause, Expr, ExprKind, InterpPart, MatchClause, PatternElement, PatternPath};

use super::tree::{walk_expr, walk_expr_with, SubqueryDescent};

/// The pattern list a clause carries: `MATCH` and `CREATE` own a list,
/// `MERGE` a single pattern. The one clause→pattern-list mapping — the shape
/// rules and the traversal-bound scan read it instead of re-spelling the
/// match.
pub(crate) fn clause_patterns(clause: &Clause) -> Option<&[Spanned<PatternPath>]> {
    match clause {
        Clause::Match(mc) => Some(&mc.pattern),
        Clause::Create(cc) => Some(&cc.pattern),
        Clause::Merge(mc) => Some(std::slice::from_ref(&mc.pattern)),
        _ => None,
    }
}

/// The pattern a pattern-carrying expression embeds: a `shortestPath()` /
/// `allShortestPaths()` expression, a pattern predicate, or a pattern
/// comprehension. The one expression→pattern mapping the shape rules and
/// the traversal-bound scan read instead of re-spelling the match.
pub(crate) fn pattern_of_expr(expr: &Expr) -> Option<&Spanned<PatternPath>> {
    match &expr.kind {
        ExprKind::ShortestPath(shortest) => Some(&shortest.pattern),
        ExprKind::PatternPredicate(predicate) => Some(&predicate.pattern),
        ExprKind::PatternComprehension(comprehension) => Some(&comprehension.pattern),
        _ => None,
    }
}

/// Whether a clause mutates the graph: the updating clauses plus a nested
/// `FOREACH` (its body is writes only). This is the one positive
/// classification — `LOAD CSV` is a read, a procedure call is not statically
/// a write, and everything else is a read/projection — so consumers that
/// additionally treat one of those as a write add it explicitly, and the
/// FOREACH body rule (which admits exactly this set) cannot drift into a
/// third inverted copy.
pub(crate) fn is_updating_clause(clause: &Clause) -> bool {
    matches!(
        clause,
        Clause::Create(_)
            | Clause::Merge(_)
            | Clause::Delete(_)
            | Clause::Set(_)
            | Clause::Remove(_)
            | Clause::Foreach(_)
    )
}

/// The SEARCH score bindings a MATCH introduces in addition to its pattern names.
pub(crate) fn search_score_vars(mc: &MatchClause) -> impl Iterator<Item = &SmallName> {
    mc.search
        .iter()
        .flat_map(relate_parser::SearchClause::score_vars)
}

/// Collects every pattern variable name a single `PatternElement` brings
/// into scope: a node's or relationship's own `variable`, or -- for a
/// CIP-28 `Quantified` element -- every named element inside its operand
/// (which become "group variables" in the enclosing scope) plus its own
/// subpath variable, if any. Used by every "which
/// variables does this MATCH/CREATE/MERGE pattern bind" scope-tracking
/// check in this module so a group variable is visible to the rest of the
/// query exactly like any other pattern variable.
pub(crate) fn collect_pattern_element_vars(
    elem: &PatternElement,
    out: &mut IdentHashSet<SmallName>,
) {
    for_each_element_var(elem, &mut |name, _| {
        out.insert(name.clone());
    });
}

/// The one walk over the variables a pattern element introduces (a node's
/// or relationship's own variable, or a quantified operand's variables plus
/// its subpath variable). Both [`collect_pattern_element_vars`]'s set fold
/// and [`pattern_vars`]'s ordered list consume it.
fn for_each_element_var<'a>(
    elem: &'a PatternElement,
    visit: &mut impl FnMut(&'a SmallName, Option<Span>),
) {
    match elem {
        PatternElement::Node(np) => {
            if let Some(v) = &np.variable {
                visit(v, np.variable_span.0);
            }
        }
        PatternElement::Relationship(rp) => {
            if let Some(v) = &rp.variable {
                visit(v, rp.variable_span.0);
            }
        }
        PatternElement::Quantified(qpp) => {
            for inner in &qpp.elements {
                for_each_element_var(inner, visit);
            }
            if let Some(v) = &qpp.subpath_variable {
                visit(v, qpp.body_span.0);
            }
        }
    }
}

/// The argument index of `vector_distance`/`vector_norm`'s bare
/// distance-metric keyword, or `None` for every other function — the one
/// home of that fact, consulted by both the variable walker's edge filter
/// ([`collect_expr_variables`]) and the lowering's metric-keyword rewrite
/// (`lower::expr::resolve_vector_metric_arg`).
pub(crate) fn distance_metric_arg_index(name: &str) -> Option<usize> {
    match name.to_lowercase().as_str() {
        "vector_distance" => Some(2),
        "vector_norm" => Some(1),
        _ => None,
    }
}

/// Collect all variable names referenced in an expression.
///
/// Rides the shared self-capping walker ([`walk_expr_with`]) with an edge
/// filter that reproduces the historical hand-rolled recursion's reach
/// exactly: it descends into property *values*, binary/unary/comparison
/// operands, function arguments, list/map items, parentheses,
/// subscripts/slices, `IN`, `IS NULL`/`IS TYPE`/`IS NORMALIZED`, string
/// matches, CASE arms and `HAS LABEL` operands — but not into a dynamic
/// property *key* (`n[<expr>]`), the bare distance-metric keyword of
/// `vector_distance`/`vector_norm` (CIP-214: e.g. EUCLIDEAN parses
/// identically to a variable reference but is resolved as a metric literal
/// in `function.rs`, not looked up in row scope), or any scope-introducing
/// or pattern-bearing construct (list/pattern comprehensions, quantifiers,
/// `reduce`/`allReduce`, map projections, `shortestPath()`, pattern
/// predicates): variables used inside those are bound there, not references
/// in the enclosing scope. Subquery bodies (`EXISTS`/`COUNT`/`COLLECT
/// { … }`) are opaque leaves to the walker, as they were to the hand-rolled
/// recursion.
/// The reach-independent lexical-identity exclusions, one predicate: a
/// dynamic property key (`n[<expr>]`) and the bare distance-metric
/// keyword argument of `vector_distance`/`vector_norm` (see
/// [`distance_metric_arg_index`]) both parse as variable references
/// without *being* reads — every reach (the scope reach and the
/// whole-tree mention reach) excludes them.
pub(crate) fn lexical_identity_excluded(parent: &Expr, child: &Expr) -> bool {
    match &parent.kind {
        ExprKind::Property(p) => !std::ptr::eq(child, &p.expr),
        ExprKind::FunctionCall(fc) => fc
            .name
            .with_str(distance_metric_arg_index)
            .and_then(|metric| fc.args.get(metric))
            .is_some_and(|a| std::ptr::eq(child, a)),
        _ => false,
    }
}

/// The edge filter of the scope-reach expression walk: whether a scope check
/// descends from `parent` into `child` ([`collect_expr_variables`] and the
/// post-projection subclause visibility rule both read the same reach, so a
/// construct that binds its own variables cannot leak them as outer
/// references).
pub(crate) fn expr_child_reaches_scope(parent: &Expr, child: &Expr) -> bool {
    if lexical_identity_excluded(parent, child) {
        return false;
    }
    match &parent.kind {
        // The property's value side and a call's non-metric arguments —
        // the children the lexical-identity predicate did not exclude.
        ExprKind::Property(_)
        | ExprKind::FunctionCall(_)
        | ExprKind::Binary(_)
        | ExprKind::Comparison(_)
        | ExprKind::Unary(_)
        | ExprKind::List(_)
        | ExprKind::PathConstruct(_)
        | ExprKind::Paren(_)
        | ExprKind::Subscript(_)
        | ExprKind::In(_)
        | ExprKind::IsNull(_)
        | ExprKind::IsType(_)
        | ExprKind::IsNormalized(_)
        | ExprKind::ChronologicalCompare(_)
        | ExprKind::StringMatch(_)
        | ExprKind::Case(_)
        | ExprKind::HasLabel(_)
        | ExprKind::Map(_) => true,
        // CIP-261: embeds are full expressions and must be walked.
        ExprKind::StringInterp(parts) => parts
            .iter()
            .any(|part| matches!(part, InterpPart::Interp(e) if std::ptr::eq(child, e.as_ref()))),
        // CIP-272: only a map comprehension's source is in the enclosing
        // scope; its key, value and WHERE sit under its own binders.
        ExprKind::MapComprehension(mc) => std::ptr::eq(child, &mc.source_expr),
        _ => false,
    }
}

pub(crate) fn collect_expr_variables(expr: &Expr, vars: &mut IdentHashSet<SmallName>) {
    let mut visit = |node: &Expr| {
        if let ExprKind::Variable(v) = &node.kind {
            vars.insert(v.clone());
        }
        Ok(())
    };
    let enter_child = expr_child_reaches_scope;
    // Infallible here: the visitor never fails, and every caller runs after
    // the whole-tree depth cap, so the walker's own cap cannot fire on
    // these trees (the hand-rolled recursion would have overflowed instead).
    let result = walk_expr_with(expr, &mut visit, enter_child, SubqueryDescent::Opaque);
    debug_assert!(
        result.is_ok(),
        "collect_expr_variables walked a tree that already passed the depth cap"
    );
}

/// Where `expr` first reads the variable `name` (ADR-0867): the span of the
/// reference a scope rejection is about, over the same reach as
/// [`collect_expr_variables`]. `None` when it never reads it, or the node is
/// unspanned.
pub(crate) fn variable_reference_span(expr: &Expr, name: &SmallName) -> Option<relate_model::Span> {
    let mut found = None;
    let mut visit = |node: &Expr| {
        if found.is_none() {
            if let ExprKind::Variable(v) = &node.kind {
                if v == name {
                    found = node.span;
                }
            }
        }
        Ok(())
    };
    let result = walk_expr_with(
        expr,
        &mut visit,
        expr_child_reaches_scope,
        SubqueryDescent::Opaque,
    );
    debug_assert!(
        result.is_ok(),
        "variable_reference_span walked a tree that already passed the depth cap"
    );
    found
}

/// Whether an expression reads the outer variable `name` — the
/// whole-tree reach over the one find-in-expression scaffolding
/// ([`crate::ast::tree::expr_contains`] with `SubqueryDescent::Enter`,
/// the lexical-identity exclusions kept, everything else entered):
/// subquery bodies (`EXISTS`/`COUNT`/`COLLECT { … }`) and comprehension
/// and quantifier bodies are walked, because a body can *read* an
/// enclosing variable (a correlated reference) — the score-half
/// classification of a searching MATCH's outer WHERE needs exactly that
/// question answered (ADR-0678's split: a score read inside a
/// correlated body still makes the conjunct a post-filter, or the
/// pattern-side probe evaluates it with no score binding at all).
///
/// A body where a binder of the same name is local is *not* a read: the
/// scope table ([`scoped::shadows_in_child`], the one binder table every
/// scoped pass shares) skips the edges inside the binder's scope, while
/// the source list and a `reduce` initializer — evaluated outside it —
/// are still visited. A bare map-projection selector (`n{s}`) reads the
/// name without an expression edge (it is `s: s`), unlike the property
/// selector `n{.s}` and the value of an explicit `n{s: …}` entry.
pub(crate) fn expr_mentions_variable(expr: &Expr, name: &SmallName) -> bool {
    crate::ast::tree::expr_contains(
        expr,
        |parent, child| {
            !lexical_identity_excluded(parent, child)
                && !scoped::shadows_in_child(parent, child, name)
        },
        |node| match &node.kind {
            ExprKind::Variable(v) => v == name,
            ExprKind::MapProjection(p) => p.items.iter().any(
                |item| matches!(item, relate_parser::MapProjectionItem::Variable(v) if v == name),
            ),
            _ => false,
        },
        crate::ast::tree::SubqueryDescent::Enter,
    )
}

/// Bind every variable a pattern introduces into `bound`: each path's own
/// variable, then its elements' node/relationship variables. Shared by the
/// MATCH/CREATE/MERGE arms of the scope walkers in [`crate::validate`].
pub(crate) fn bind_pattern_vars(
    patterns: &[Spanned<PatternPath>],
    bound: &mut IdentHashSet<SmallName>,
) {
    for name in pattern_vars(patterns) {
        bound.insert(name.clone());
    }
}

/// Every variable a pattern introduces, in the canonical order: each path's
/// own variable first, then its elements' variables (quantified operands
/// and subpath variables included). The one enumeration both
/// [`bind_pattern_vars`] and call_scope's checked binder consume.
pub(crate) fn pattern_vars(patterns: &[Spanned<PatternPath>]) -> Vec<&SmallName> {
    pattern_var_decls(patterns)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// [`pattern_vars`] with where each name was written (ADR-0867): the
/// enumeration a located scope rejection reads. A path's own name carries
/// the path's start; an unspanned (synthesized) declaration carries `None`.
pub(crate) fn pattern_var_decls(
    patterns: &[Spanned<PatternPath>],
) -> Vec<(&SmallName, Option<relate_model::Span>)> {
    let mut out = Vec::new();
    for path in patterns {
        out.extend(path.path_names().map(|name| (name, path.span())));
        for elem in &path.elements {
            for_each_element_var(elem, &mut |name, at| out.push((name, at)));
        }
    }
    out
}

/// Every predicate `WHERE` a pattern carries, borrowed from the pattern
/// and handed to `visit` — a path's trailing `WHERE`, each node and
/// relationship element's own, and each quantified group's (descending
/// into its nested elements) — stopping at the first refusal. The one
/// enumeration the boolean-position rules read (the front battery's and
/// the scope-ordered pass's), so the element-predicate positions cannot
/// drift between the two.
pub(crate) fn for_each_pattern_where(
    patterns: &[Spanned<PatternPath>],
    visit: &mut impl FnMut(&Expr) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    fn element_wheres(
        element: &PatternElement,
        visit: &mut impl FnMut(&Expr) -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let where_expr = match element {
            PatternElement::Node(node) => node.where_expr.as_ref(),
            PatternElement::Relationship(rel) => rel.where_expr.as_ref(),
            PatternElement::Quantified(quantified) => {
                if let Some(where_expr) = quantified.where_expr.as_ref() {
                    visit(where_expr)?;
                }
                for inner in &quantified.elements {
                    element_wheres(inner, visit)?;
                }
                return Ok(());
            }
        };
        if let Some(where_expr) = where_expr {
            visit(where_expr)?;
        }
        Ok(())
    }
    for path in patterns {
        if let Some(where_expr) = path.where_expr.as_ref() {
            visit(where_expr)?;
        }
        for elem in &path.elements {
            element_wheres(elem, visit)?;
        }
    }
    Ok(())
}

/// The expression-local binder names of one root, derived from the one
/// per-node binder table ([`scoped::binder_names_of`]) — a quantifier's,
/// a list or map comprehension's, `reduce`/`allReduce`'s and a pattern
/// comprehension's names, whatever the table knows. A reference to one
/// inside the binder's body reads the bound element, not any
/// clause-scope binding of the same name, so a scoped pass treats it as
/// undecided — the shadowing rule that keeps the quantifier gap (the
/// scoped passes' deliberate under-approximation) from becoming an
/// over-rejection. The set is collected per root (a name a sibling
/// position still references outside the binder's body loses its
/// rejection there too — the same under-approximation, the safe
/// direction); both scoped passes collect it — the typed builtin
/// arguments' ([`crate::validate::static_args`]) and the boolean
/// positions' ([`crate::validate::boolean_scope`]) — so the shadowing
/// cannot drift between them.
pub(crate) fn binder_names(expr: &Expr) -> Result<IdentHashSet<SmallName>, EngineError> {
    let mut names = IdentHashSet::default();
    walk_expr(expr, &mut |expr| {
        if let Some(binders) = scoped::binder_names_of(expr) {
            names.extend(binders.into_iter().cloned());
        }
        Ok(())
    })?;
    Ok(names)
}

/// The name-set view the canonical scope checks read: a plain set of
/// in-scope names, or a scope carrier whose entry presence IS its name
/// set (the constraints walk's `ExprScope`) — one spelling of every
/// definedness check over either shape.
pub(crate) trait NameSet {
    fn contains_name(&self, name: &SmallName) -> bool;
}

impl NameSet for IdentHashSet<SmallName> {
    fn contains_name(&self, name: &SmallName) -> bool {
        self.contains(name)
    }
}

/// The mutable half of [`NameSet`]: a fresh-declaration binding surface.
/// A plain set inserts; a carrier inserts the entry while preserving any
/// classification the name already carries (undecided for a fresh one),
/// so the shared binding-shape helpers walk either shape. A clause that
/// *rebinds* a potentially shadowed name to an unconstrained value (such
/// as procedure `YIELD` outputs) uses the carrier's explicit rebind method
/// (e.g. `ExprScope::rebind_untyped`) instead of `bind_name`.
pub(crate) trait NameBinding: NameSet {
    fn bind_name(&mut self, name: SmallName);

    fn bind_names(&mut self, names: impl IntoIterator<Item = SmallName>) {
        for name in names {
            self.bind_name(name);
        }
    }
}

impl NameBinding for IdentHashSet<SmallName> {
    fn bind_name(&mut self, name: SmallName) {
        self.insert(name);
    }
}

/// Check that every variable `expr` references is in `scope`; the first
/// offender raises the canonical `UndefinedVariable` error. The one
/// expression-scope check: [`crate::validate::expressions`] uses it at every
/// expression position and [`crate::call_scope`] uses it for its strict
/// undefined-variable clause checks. The check rides the scope-aware
/// walker ([`walk_expr_scoped`]), so a comprehension's, quantifier's or
/// `reduce`'s binders shadow their own bodies (`{k : v IN m | k : v}`,
/// `[x IN n.list | x + q]`) exactly as the planner resolves them, while
/// every other read — the sources included — must be in scope. Every
/// operand of a boolean connective is resolved — including the operand
/// the lowering's constant fold later discards (`x OR true`,
/// `x AND false`): the reference engine (2026.11) reports the unbound
/// name at compile time instead of skipping the dead side.
pub(crate) fn check_expr_vars_defined(
    expr: &Expr,
    scope: &impl NameSet,
) -> Result<(), EngineError> {
    let mut visitor = DefinedNamesVisitor {
        binders: BinderStack::default(),
        vars: IdentHashSet::default(),
        first_read: Default::default(),
    };
    walk_expr_scoped(expr, &mut visitor)?;
    check_names_allowed_at(&visitor.vars, &visitor.first_read, |v| {
        scope.contains_name(v)
    })
}

/// The scope check's [`ScopedExprVisitor`]: an `enter_expr` variable is
/// an outer reference unless a binder opened where it sits shadows it
/// (the walker's one binder table), and everything else is no policy of
/// this check — pattern-edge names keep their own validators, and a
/// subquery body is the caller's scope model, never this expression's.
/// A map projection's bare-variable selector is a read of the
/// surrounding scope, so it is collected here with the same shadowing —
/// never through the walker's `read_name` event, which also fires for
/// pattern-comprehension pattern variables before their binders open.
struct DefinedNamesVisitor {
    binders: BinderStack,
    vars: IdentHashSet<SmallName>,
    /// Where each variable was first read (ADR-0867), for the rejection.
    first_read: crate::ident_hash::IdentHashMap<SmallName, Span>,
}

impl ScopedExprVisitor for DefinedNamesVisitor {
    fn enter_expr(&mut self, expr: &Expr) -> Result<(), EngineError> {
        match &expr.kind {
            ExprKind::Variable(v) => {
                if !self.binders.shadows(v) {
                    self.vars.insert(v.clone());
                    if let Some(at) = expr.span {
                        self.first_read.entry(v.clone()).or_insert(at);
                    }
                }
            }
            ExprKind::MapProjection(projection) => {
                for item in &projection.items {
                    if let relate_parser::MapProjectionItem::Variable(name) = item {
                        if !self.binders.shadows(name) {
                            self.vars.insert(name.clone());
                        }
                    }
                }
            }
            _ => {}
        }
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
}

/// Whether a pattern is relationship-bearing: a `Relationship` element, or
/// a `Quantified` element (which always wraps a relationship-bearing body —
/// the parser already enforces that). The one test every
/// "is this a single-node pattern" gate consults.
pub(crate) fn has_relationship(pattern: &PatternPath) -> bool {
    pattern.elements.iter().any(|e| {
        matches!(
            e,
            PatternElement::Relationship(_) | PatternElement::Quantified(_)
        )
    })
}

/// [`check_expr_vars_defined`]'s pattern twin: every variable the patterns
/// introduce (quantified operands and subpath variables included) must
/// satisfy `allowed`, else [`EngineError::undefined_variable`] naming the
/// sorted-first offender.
pub(crate) fn check_pattern_vars_allowed(
    patterns: &[Spanned<PatternPath>],
    allowed: impl Fn(&SmallName) -> bool,
) -> Result<(), EngineError> {
    let mut vars = IdentHashSet::default();
    bind_pattern_vars(patterns, &mut vars);
    check_names_allowed(&vars, allowed)
}

/// Check one bare name's scope membership: the leaf of
/// [`check_expr_vars_defined`], for callers holding a bare name (a SET
/// item's target) rather than an expression to walk.
pub(crate) fn check_name_defined(
    name: &SmallName,
    scope: &impl NameSet,
) -> Result<(), EngineError> {
    if scope.contains_name(name) {
        return Ok(());
    }
    Err(name.with_str(EngineError::undefined_variable))
}

/// [`check_expr_vars_defined`]'s names-plus-predicate generalization: every
/// name in `names` must satisfy `allowed`, else the canonical
/// [`undefined_variable_error`] naming the first offender in sorted order
/// (deterministic across builds). The ORDER BY visibility rules use it with
/// their per-mode predicates.
pub(crate) fn check_names_allowed(
    names: &IdentHashSet<SmallName>,
    allowed: impl Fn(&SmallName) -> bool,
) -> Result<(), EngineError> {
    check_names_allowed_at(names, &Default::default(), allowed)
}

/// [`check_names_allowed`] with where each name was first read: the
/// rejection is located at the offender's read when the caller knows it
/// (ADR-0867).
pub(crate) fn check_names_allowed_at(
    names: &IdentHashSet<SmallName>,
    spans: &crate::ident_hash::IdentHashMap<SmallName, Span>,
    allowed: impl Fn(&SmallName) -> bool,
) -> Result<(), EngineError> {
    // `SmallName`'s `Ord` is name-text order, so the sorted-first offender
    // is the lexicographically smallest name text (ADR-0505 §4).
    let mut sorted: Vec<&SmallName> = names.iter().collect();
    sorted.sort();
    for name in sorted {
        if !allowed(name) {
            return Err(name
                .with_str(EngineError::undefined_variable)
                .located(spans.get(name).copied()));
        }
    }
    Ok(())
}

/// One embedded expression of a CIP-261 interpolated string literal
/// (`s'...{expr}...'`): yields each `Interp` part's expression, skipping
/// the inert `Text` parts. Shared by every validator that must look inside
/// an interpolation.
pub(crate) fn interp_embeds(parts: &[InterpPart]) -> impl Iterator<Item = &Expr> {
    parts.iter().filter_map(|p| match p {
        InterpPart::Interp(e) => Some(e.as_ref()),
        InterpPart::Text(_) => None,
    })
}

/// The one VALUE-binding admission rule, the shared half of every gate: a
/// name may bind once per statement (`seen`) and once per clause
/// (`clause_names`) — a second binding is the authored
/// `VariableAlreadyBinding`. [`bind_new_value_names`] folds it for the
/// gates whose per-binding work is a check; the type pass's typed
/// admission reads the predicate inside its two-phase loop (its kind
/// commit waits for the clause's end, so same-clause bindings stay
/// invisible to each other's classification).
pub(crate) fn admit_value_binding(
    name: &SmallName,
    seen: &IdentHashSet<SmallName>,
    clause_names: &mut IdentHashSet<SmallName>,
) -> Result<(), EngineError> {
    if seen.contains(name) || !clause_names.insert(name.clone()) {
        return Err(name.with_str(EngineError::duplicate_variable));
    }
    Ok(())
}

/// The one VALUE-binding admission fold: [`admit_value_binding`]'s rule
/// statement-wide, each binding's own expression checked against the
/// pre-clause scope (`seen`, extended per clause, so a same-clause
/// binding is invisible to its siblings — the one per-binding check,
/// inlined here because every caller runs it; the admission predicate
/// itself stays the one gate in [`admit_value_binding`]). Returns every
/// admitted name for the caller's own stickiness bookkeeping; the
/// per-walk scope types stay the callers' business.
pub(crate) fn bind_new_value_names<'a>(
    defs: impl IntoIterator<Item = &'a relate_parser::ValueClause>,
    seen: &mut IdentHashSet<SmallName>,
) -> Result<IdentHashSet<SmallName>, EngineError> {
    let mut consts = IdentHashSet::default();
    for vc in defs {
        let mut clause_names = IdentHashSet::default();
        for binding in &vc.bindings {
            check_expr_vars_defined(&binding.expr, seen)?;
            admit_value_binding(&binding.name, seen, &mut clause_names)?;
        }
        // `consts` is exactly the union of the per-clause admitted names —
        // derived, never a second per-binding insert.
        consts.extend(clause_names.iter().cloned());
        seen.extend(clause_names.iter().cloned());
    }
    Ok(consts)
}

mod chain;
mod projection;
mod scoped;

pub(crate) use chain::{
    stage_chain, union_arms, union_chain, union_links, walk_statement_scoped, StagePos, UnionKind,
};
pub(crate) use projection::{
    clause_introduced_names, clause_node_names, project_with, projected_names, projected_node_scope,
};
pub(crate) use scoped::{walk_expr_scoped, BinderStack, ScopedExprVisitor};

#[cfg(test)]
pub(crate) mod tests;
