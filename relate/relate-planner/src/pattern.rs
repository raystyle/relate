//! Pattern semantic checks: inline property maps and predicates, group
//! variable scoping (QPPs), and the CREATE/MERGE pattern restrictions.

use std::collections::HashSet;

use relate_core::{Error, Result};
use relate_front::validate::WriteClause;
use relate_ir::{
    any_pattern_payload, expr_vars, walk_pattern_elements, walk_pattern_payloads, PathPattern,
    PatternElement, PatternPayload,
};
use relate_names::SmallName;

use crate::binding::{require_bound, Binding, Env, EnvBridge};
use crate::expr_check::{check_expr, check_pred, ExprCtx};

pub(crate) fn check_path_exprs(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    p: &PathPattern,
) -> Result<()> {
    // Exactly one view is validated, selected by the IR's own
    // post-rewrite payload precedence ([`walk_pattern_payloads`]): the
    // compact `nodes`/`rels` legs when they are the authoritative view
    // (a folded pattern — and the only view hand-built legacy IR
    // carries), the lossless `elements` sequence for quantified/GPM
    // shapes. Never both: a parsed pattern populates both views, so the
    // compact loops this replaces re-validated every payload the
    // element walk visited and read the pre-fold twins.
    //
    // The quantified arm keeps the per-group env recursion
    // ([`check_quantified_group`]): a group's inner payloads check
    // against the group-local env, which a flat walk cannot thread, so
    // the arm recurses itself — and the walk's own descent into the
    // group would re-validate those inner payloads against the outer
    // env (falsely rejecting the group's inner names). The addresses
    // the arm's recursion covers are skipped when the walk delivers
    // them, collected by the same element walk that delivers them.
    let mut error: Option<Error> = None;
    let mut group_inner: Vec<usize> = Vec::new();
    walk_pattern_payloads(p, &mut |payload| {
        if error.is_some() || group_inner.contains(&payload_addr(payload)) {
            return;
        }
        let checked = match payload {
            PatternPayload::Node(node) => check_node_payload(ctx, is_write_procedure, node),
            PatternPayload::Relationship(rel) => check_rel_payload(ctx, is_write_procedure, rel),
            PatternPayload::Quantified(qpp) => {
                walk_pattern_elements(&qpp.elements, &mut |inner| {
                    group_inner.push(payload_addr(inner));
                });
                check_quantified_group(ctx, is_write_procedure, qpp)
            }
        };
        if let Err(err) = checked {
            error = Some(err);
        }
    });
    if let Some(err) = error {
        return Err(err);
    }
    if let Some(predicate) = &p.where_clause {
        check_pred(ctx, is_write_procedure, predicate)?;
    }
    Ok(())
}

/// One payload's address — the identity the quantified arm's skip set
/// reads: a payload the group recursion already validated against its
/// group-local env is not re-validated by the walk's own descent into
/// the group.
fn payload_addr(payload: PatternPayload<'_>) -> usize {
    match payload {
        PatternPayload::Node(node) => std::ptr::from_ref(node) as usize,
        PatternPayload::Relationship(rel) => std::ptr::from_ref(rel) as usize,
        PatternPayload::Quantified(qpp) => std::ptr::from_ref(qpp) as usize,
    }
}

/// One node payload's expression checks: its property map and its inline
/// predicate, against the env the caller's view carries — the arm both
/// payload views share.
fn check_node_payload(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    node: &relate_ir::NodePattern,
) -> Result<()> {
    if let Some(expr) = &node.properties {
        check_expr(ctx, is_write_procedure, expr)?;
    }
    if let Some(predicate) = &node.where_clause {
        check_pred(ctx, is_write_procedure, predicate)?;
    }
    Ok(())
}

fn rel_where_locals(rel: &relate_ir::RelPattern) -> Vec<(&SmallName, Binding)> {
    if !rel.quantification.is_postfix() {
        return Vec::new();
    }
    rel.variable
        .iter()
        .map(|name| (name, Binding::Rel))
        .collect()
}

/// One relationship payload's expression checks — the arm both payload
/// views share. A quantified relationship's inline predicate is checked
/// against a local env carrying its own variable, the per-element rule
/// the group arms read.
fn check_rel_payload(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    rel: &relate_ir::RelPattern,
) -> Result<()> {
    if let Some(expr) = &rel.properties {
        check_expr(ctx, is_write_procedure, expr)?;
    }
    if let Some(predicate) = &rel.where_clause {
        let local = rel_where_locals(rel);
        ctx.with_locals(&local, |inner| {
            check_pred(inner, is_write_procedure, predicate)
        })?;
    }
    Ok(())
}

/// One quantified group's checks — the quantified arm both views share:
/// the group's non-local group-variable refusal, then its inner
/// payloads against the group-local env (the per-group recursion
/// [`check_gpm_element_exprs`]), then the group's own predicate. The
/// group's local names, predicate variables and local binding env all
/// derive from ONE pass over its element vocabulary — each element
/// matched once.
fn check_quantified_group(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    qpp: &relate_ir::QuantifiedPathPattern,
) -> Result<()> {
    // The group's element bindings, plus its subpath names (which bind no
    // element): together the group-local names.
    let mut local: Vec<(&SmallName, Binding)> = Vec::new();
    let mut subpath_names: Vec<&SmallName> = Vec::new();
    let mut predicate_var_names: HashSet<String> = HashSet::new();
    for inner in &qpp.elements {
        match inner {
            PatternElement::Node(node) => {
                if let Some(name) = &node.variable {
                    local.push((name, Binding::Node));
                }
                if let Some(predicate) = &node.where_clause {
                    expr_vars(predicate, &mut predicate_var_names);
                }
            }
            PatternElement::Relationship(rel) => {
                if let Some(name) = &rel.variable {
                    local.push((name, Binding::Rel));
                }
                if let Some(predicate) = &rel.where_clause {
                    expr_vars(predicate, &mut predicate_var_names);
                }
            }
            PatternElement::Quantified(nested) => {
                if let Some(name) = &nested.subpath_variable {
                    subpath_names.push(name);
                }
            }
        }
    }
    if let Some(name) = &qpp.subpath_variable {
        subpath_names.push(name);
    }
    if let Some(predicate) = &qpp.where_clause {
        expr_vars(predicate, &mut predicate_var_names);
    }
    // Classify once at the sink: the IR walk collects reads as text (its
    // collecting signature), and the verdict's vocabulary is the typed
    // one — the one conversion happens here, so the verdict compares
    // typed names directly and carries no `from_name` round-trip.
    let predicate_vars: HashSet<SmallName> = predicate_var_names
        .iter()
        .map(|name| SmallName::from_name(name.as_str()))
        .collect();
    if predicate_vars.iter().any(|name| {
        let is_local =
            local.iter().any(|(bound, _)| *bound == name) || subpath_names.contains(&name);
        !is_local && ctx.env.get_name(name) == Some(&Binding::Group)
    }) {
        return Err(Error::syntax(
            "NonLocalGroupVariableReference: quantified predicates cannot reference another group variable",
        ));
    }
    ctx.with_locals(&local, |local_ctx| {
        check_gpm_element_exprs(local_ctx, is_write_procedure, &qpp.elements)?;
        if let Some(predicate) = &qpp.where_clause {
            check_pred(local_ctx, is_write_procedure, predicate)?;
        }
        Ok(())
    })
}

/// The per-group env recursion — one element list's payloads through
/// the shared payload arms, each nested quantified group through
/// [`check_quantified_group`] with its own local env.
fn check_gpm_element_exprs(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    elements: &[PatternElement],
) -> Result<()> {
    for element in elements {
        match element {
            PatternElement::Node(node) => check_node_payload(ctx, is_write_procedure, node)?,
            PatternElement::Relationship(rel) => check_rel_payload(ctx, is_write_procedure, rel)?,
            PatternElement::Quantified(qpp) => {
                check_quantified_group(ctx, is_write_procedure, qpp)?
            }
        }
    }
    Ok(())
}

pub(crate) fn check_write_label_exprs(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    p: &PathPattern,
) -> Result<()> {
    fn check_label(
        ctx: ExprCtx<'_>,
        is_write_procedure: &mut impl FnMut(&str) -> bool,
        expr: &relate_ir::LabelExpr,
    ) -> Result<()> {
        match expr {
            relate_ir::LabelExpr::Dynamic { expr, .. } => check_expr(ctx, is_write_procedure, expr),
            relate_ir::LabelExpr::Not(inner) => check_label(ctx, is_write_procedure, inner),
            relate_ir::LabelExpr::And(items) | relate_ir::LabelExpr::Or(items) => {
                for item in items {
                    check_label(ctx, is_write_procedure, item)?;
                }
                Ok(())
            }
            relate_ir::LabelExpr::Label(_) | relate_ir::LabelExpr::Wildcard => Ok(()),
        }
    }
    for node in &p.nodes {
        if let Some(expr) = &node.label_expr {
            check_label(ctx, is_write_procedure, expr)?;
        }
    }
    for rel in &p.rels {
        if let Some(expr) = &rel.type_expr {
            check_label(ctx, is_write_procedure, expr)?;
        }
    }
    Ok(())
}

/// Named variables in a pattern predicate / shortestPath must already be bound.
pub(crate) fn check_pattern_pred_vars(
    ctx: ExprCtx<'_>,
    is_write_procedure: &mut impl FnMut(&str) -> bool,
    p: &PathPattern,
) -> Result<()> {
    for name in p.path_names() {
        require_bound(ctx.env, name)?;
    }
    for n in &p.nodes {
        if let Some(v) = &n.variable {
            require_bound(ctx.env, v)?;
        }
        if let Some(e) = &n.properties {
            check_expr(ctx, is_write_procedure, e)?;
        }
    }
    for r in &p.rels {
        if let Some(v) = &r.variable {
            require_bound(ctx.env, v)?;
        }
        if let Some(e) = &r.properties {
            check_expr(ctx, is_write_procedure, e)?;
        }
    }
    Ok(())
}

pub(crate) fn check_write_rels(p: &PathPattern, clause: WriteClause) -> Result<()> {
    if p.where_clause.is_some()
        || p.elements
            .iter()
            .any(|element| element.inline_where().is_some())
    {
        return Err(Error::syntax(
            "InvalidNodePatternPredicate: inline pattern predicates are not allowed in CREATE/MERGE",
        ));
    }
    if p.elements.iter().any(PatternElement::unrolls) {
        return Err(Error::syntax(
            "CreatingVarLength: variable-length relationships cannot be created",
        ));
    }
    for r in &p.rels {
        if r.quantification.is_var_length() {
            return Err(Error::syntax(
                "CreatingVarLength: variable-length relationships cannot be created",
            ));
        }
        if clause == WriteClause::Create && r.direction == relate_ir::Direction::Both {
            return Err(Error::syntax(
                "RequiresDirectedRelationship: CREATE requires a directed relationship",
            ));
        }
        if r.types.len() != 1 && !r.type_expr.as_ref().is_some_and(|e| !e.is_dynamic_free()) {
            return Err(Error::syntax(
                "NoSingleRelationshipType: CREATE/MERGE requires exactly one relationship type",
            ));
        }
    }
    Ok(())
}

/// Whether a path pattern references a dynamic name operand anywhere:
/// node label expressions and relationship type expressions, visited
/// through the IR's one post-rewrite payload walk — the compact
/// `nodes`/`rels` view authoritative whenever it is populated, the
/// lossless `elements` sequence for quantified/GPM shapes, never both
/// (walking both would double-visit payloads and read pre-fold twins).
/// Relationship where-clauses and property maps are `Expr`s the plan
/// walk in `plan_contains_dynamic_operands` already visits.
pub(crate) fn pattern_contains_dynamic_operands(pattern: &PathPattern) -> bool {
    any_pattern_payload(pattern, &mut |payload| match payload {
        PatternPayload::Node(node) => node
            .label_expr
            .as_ref()
            .is_some_and(|e| !e.is_dynamic_free()),
        PatternPayload::Relationship(rel) => {
            rel.type_expr.as_ref().is_some_and(|e| !e.is_dynamic_free())
        }
        // The group itself carries no name operand; the payloads nested
        // in it arrive as their own visits.
        PatternPayload::Quantified(_) => false,
    })
}

/// 42N66: a `shortestPath()`/`allShortestPaths()` pattern may not traverse a
/// relationship variable the enclosing scope already binds ("Bound
/// relationships are not allowed in calls to the shortestPath() function").
/// A shadowable non-entity import is *fresh* for the binding, so it does not
/// count as bound — the binder's own answer
/// ([`crate::binding::effectively_bound`]).
pub(crate) fn check_shortest_path_bound_relationships(
    patterns: &[PathPattern],
    env: &crate::binding::Env,
    shadowable: &std::collections::HashSet<String>,
) -> Result<()> {
    for path in patterns {
        if !path.is_shortest_path_function {
            continue;
        }
        let bound = path
            .relationship_variables()
            .find(|name| crate::binding::effectively_bound(env, shadowable, name));
        if let Some(name) = bound {
            return Err(Error::syntax(format!(
                "VariableAlreadyBound: the relationship variable `{name}` is already bound; bound relationships are not allowed in calls to the shortestPath() function"
            )));
        }
    }
    Ok(())
}

/// The juxtaposition gate, as one named check: two adjacent node
/// elements anywhere in one path pattern — the path's top level or a
/// quantified group's nested body, the same grammar rule at every
/// nesting level — is the juxtaposition spelling the reference engine
/// rejects with `Juxtaposition is currently only supported for
/// quantified path patterns`. Juxtaposition is legal only where a
/// parenthesized quantified path pattern is one of the juxtaposed
/// elements — node↔group (`(x)((a)-->(b))*(y)`), group↔node,
/// group↔group — and every one of those element lists carries no
/// adjacent node pair, so the pair scan is the whole rule. No
/// whole-path suppressions: the gate this replaces stood down for any
/// path holding a quantified element (or a mode, selector, or pattern
/// WHERE), and a postfix-quantified relationship (`-[:R]-{0,1}`, the
/// legacy `[:R*1..2]`) lowers to the same `Quantified` element a real
/// group does, so juxtaposed nodes after one — and pairs beside a
/// genuine group — escaped the gate. No spelling whitelist answers:
/// the reference engine rejects the juxtaposed pair inside a genuine
/// group's body with the same message — whatever the pair's variable
/// names, a shared boundary variable included (live-verified against
/// the reference engine, 2026.10) — so the pair is always illegal.
/// Pure PathPattern-shape policy, owned here beside the other pattern-shape
/// predicates; the validate layer calls it per pattern.
pub(crate) fn check_juxtaposition(p: &PathPattern) -> Result<()> {
    if juxtaposed_node_pair(&p.elements) {
        return Err(Error::syntax(
            "Juxtaposition is currently only supported for quantified path patterns",
        ));
    }
    Ok(())
}

/// The one element-level recursion of [`check_juxtaposition`]: whether
/// `elements` holds two adjacent node elements, at this level or inside
/// any quantified group's nested body — `collect_element_bindings`'s
/// descent shape, the crate's one spelling of "walk a group's
/// elements". A group's own body is a path pattern body under the same
/// grammar, so its juxtaposed pairs are the path's pairs; the
/// implicit-boundary nodes a lowered var-length relationship wraps
/// (`(_)-[:R]->(_)`) alternate with their relationship and never pair.
fn juxtaposed_node_pair(elements: &[PatternElement]) -> bool {
    elements
        .windows(2)
        .any(|pair| matches!(pair, [PatternElement::Node(_), PatternElement::Node(_)]))
        || elements.iter().any(|element| match element {
            PatternElement::Quantified(qpp) => juxtaposed_node_pair(&qpp.elements),
            _ => false,
        })
}

/// How a quantified element introduces a name: a parenthesized group
/// variable (CIP-28: no reuse anywhere), or the relationship variable of
/// a var-length relationship (the legacy `-[r*]->` family, which lowers
/// to the implicit-boundary quantified element, LABS-661 — its reuse
/// rules are the legacy ones: the same rel variable may repeat across
/// patterns, and a pre-bound list pins the exact trail).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GroupOrigin {
    Group,
    VarLengthRel,
}

impl GroupOrigin {
    /// Whether the origin records the name in the group-owned set: only a
    /// group does; a var-length relationship never owns its name.
    fn claims_name(self) -> bool {
        matches!(self, GroupOrigin::Group)
    }

    /// Whether the outer pre-binding of a name admits this origin: a group
    /// needs a fresh name (nothing pre-binds it outside); a var-length rel
    /// reuses the legacy rule — absent or a list (a pinned UNWIND/FOR list
    /// element included, it IS a list).
    fn admits_outer(self, outer: Option<&Binding>) -> bool {
        match self {
            GroupOrigin::Group => outer.is_none(),
            GroupOrigin::VarLengthRel => outer.is_none_or(|b| b.is_list_like()),
        }
    }
}

/// Whether `name`, introduced with `origin`, may be bound by this MATCH:
/// a group variable must be fresh (not owned by another group, not
/// pre-bound outside); a var-length rel variable follows the legacy rules
/// (`bind_path`'s list reuse) — a group already owning the name or a
/// non-list pre-binding rejects it. The decision and its one error text
/// (`GroupVariableReuse`) live here, so every introduction site rejects
/// the same violation with the same message.
///
/// `seen` is the set of group-owned names — the only origin that
/// records; `GroupOrigin` selects the rule for this call, it is not a
/// stored fact.
fn name_is_legal(
    name: &SmallName,
    origin: GroupOrigin,
    outer: &Env,
    seen: &mut HashSet<SmallName>,
) -> Result<()> {
    if seen.contains(name) || !origin.admits_outer(outer.get_name(name)) {
        return Err(Error::syntax(format!(
            "GroupVariableReuse: `{name}` is already bound"
        )));
    }
    if origin.claims_name() {
        seen.insert(name.clone());
    }
    Ok(())
}

pub(crate) fn collect_qpp_group_names(
    elements: &[PatternElement],
    seen: &mut HashSet<SmallName>,
    outer: &Env,
) -> Result<()> {
    for element in elements {
        match element {
            // the postfix quantifier spelling: the rel variable follows
            // the legacy rules
            PatternElement::Relationship(rel) if rel.quantification.is_postfix() => {
                if let Some(name) = &rel.variable {
                    name_is_legal(name, GroupOrigin::VarLengthRel, outer, seen)?;
                }
            }
            PatternElement::Quantified(qpp) => {
                // A quantified element that IS a var-length relationship
                // (implicit boundary nodes, the inner rel one-hop — what
                // every `-[r*T*m..n]-` spelling lowers to) introduces its
                // rel variable under the legacy rules; any other
                // quantified shape introduces group variables.
                // the borrowed spelling: the name is only compared below,
                // so the value never needs to leave `qpp`'s borrow
                let var_length_rel = qpp
                    .implicit_var_length_rel()
                    .and_then(|rel| rel.variable.as_ref());
                // The local sweep below IS the whole policy for everything
                // named inside the quantified element: a nested quantified
                // pattern cannot occur (the parser's
                // NestedQuantification rejection refuses it at parse time; the
                // lowering quantifies top level only), so there is nothing
                // left to recurse into.
                // Document order, not per-run HashSet order: the first
                // offending name in source order is always the one the
                // error names. Borrowed — the names are only compared and
                // passed onward as &str, nothing outlives qpp's borrow
                // (the same spelling as var_length_rel).
                let mut local: Vec<&SmallName> = Vec::new();
                // the one push-if-absent: dedup preserving document order,
                // shared by every name-introduction site in the sweep
                fn remember<'a>(local: &mut Vec<&'a SmallName>, name: &'a SmallName) {
                    if !local.contains(&name) {
                        local.push(name);
                    }
                }
                for inner in &qpp.elements {
                    let name = match inner {
                        PatternElement::Node(node) => node.variable.as_ref(),
                        PatternElement::Relationship(rel) => rel.variable.as_ref(),
                        // out of contract, stated as an invariant: the
                        // parser's NestedQuantification rejection refuses a
                        // quantified element inside another, and the
                        // lowering never synthesizes one — a violation
                        // here is a parser/lowering bug, not a query
                        // condition
                        PatternElement::Quantified(_) => unreachable!(
                            "nested quantified pattern: parser rule 4 (NestedQuantification) \
                             rejects it at parse time"
                        ),
                    };
                    if let Some(name) = name {
                        remember(&mut local, name);
                    }
                }
                if let Some(name) = qpp.subpath_variable.as_ref() {
                    remember(&mut local, name);
                }
                for name in local {
                    let origin = if var_length_rel == Some(name) {
                        GroupOrigin::VarLengthRel
                    } else {
                        GroupOrigin::Group
                    };
                    name_is_legal(name, origin, outer, seen)?;
                }
            }
            PatternElement::Relationship(_) | PatternElement::Node(_) => {}
        }
    }
    Ok(())
}
