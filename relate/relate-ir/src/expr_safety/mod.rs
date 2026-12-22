//! Expression and predicate raise-safety classification: the one canonical
//! module shared by the planner (inter-clause predicate push-down, pass-through
//! `WITH` push-down, bare-node absorption, anti-join fusion) and the executor
//! (top-k windowing, id-ordered early stop, `EXISTS` projection skipping, QPP
//! shortest-route admission).
//!
//! Every safety question asks whether evaluating an expression over proven
//! binding kinds can ever raise a value-dependent runtime error. Anything not
//! proven raise-free stays conservative (`false` / `Fallible`).

mod binding_kinds;

use std::collections::BTreeMap;

use relate_core::Value;
use relate_names::SmallName;

use crate::{
    is_pred_op, BinaryOp, Expr, LabelExpr, NodePattern, PathPattern, PatternElement, UnaryOp,
};

pub use binding_kinds::BindingKinds;
use binding_kinds::{rel_binding_kind, BindingKind};

/// The variable of a bare unary built-in call `<expected>(var)` (ASCII
/// case-insensitive, non-`DISTINCT`, single variable argument).
fn unary_fn_variable<'a>(expr: &'a Expr, expected: &str) -> Option<&'a SmallName> {
    match expr {
        Expr::Function {
            name,
            distinct: false,
            args,
        } if name.with_str(|text| text.eq_ignore_ascii_case(expected)) => match args.as_slice() {
            [Expr::Variable(var)] => Some(var),
            _ => None,
        },
        _ => None,
    }
}

/// The variable of a bare `id(var)` call, the one spelling an id-ordered
/// scan recognizes (the planner's `scan_order` reads the same call).
pub fn id_call_variable(expr: &Expr) -> Option<&SmallName> {
    unary_fn_variable(expr, "id")
}

/// The literal variants of `Expr` — the one spelling of the fact every
/// safety predicate in this module reads: a literal carries no name and
/// no store access, so evaluating it cannot raise on any row.
/// `RuntimeValue` — the front's folded temporal constant
/// (`date('1990-01-01')`, parsed once at lowering, never per row) or a
/// folded `WITH` constant — is a literal leaf here: its evaluation is a
/// plain value clone. A new literal variant is added here, once.
pub fn is_literal_expr(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Null
            | Expr::Bool(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::String(_)
            | Expr::RuntimeValue(_)
    )
}

/// The root variable of a single-hop property read — the read-safety
/// vocabulary's one property shape, the canonical predicate every
/// safety grammar's `Property` arm consults with its own membership
/// test over the root. A deeper chain or any other root is `None`.
pub fn property_root_variable(expr: &Expr) -> Option<&SmallName> {
    let Expr::Property { expr, .. } = expr else {
        return None;
    };
    match expr.as_ref() {
        Expr::Variable(name) => Some(name),
        _ => None,
    }
}

/// The single element variable referenced by a bare variable, single-hop
/// property read, or `id(var)` call — shared by [`cannot_fail_over_node`] and
/// [`collect_safe_element_vars`].
fn element_var(expr: &Expr) -> Option<&SmallName> {
    match expr {
        Expr::Variable(name) => Some(name),
        Expr::Property { .. } => property_root_variable(expr),
        Expr::Function { .. } => id_call_variable(expr),
        _ => None,
    }
}

/// Whether `expr` cannot raise on any row of a scan that binds `var` to a
/// node: a literal, `var`, a property of `var`, or `id(var)`. No row in hand,
/// so the one variable the scan itself binds is the only one trusted.
pub fn cannot_fail_over_node(expr: &Expr, var: &SmallName) -> bool {
    is_literal_expr(expr) || element_var(expr) == Some(var)
}

/// Whether `expr` cannot raise on any row whose referenced variables are all
/// guaranteed live graph elements (nodes or relationships). Appends any
/// referenced variable other than `primary` into `extra_vars` so the scan
/// site can verify every extra variable is bound by the pattern itself.
pub fn collect_safe_element_vars(
    expr: &Expr,
    primary: &SmallName,
    extra_vars: &mut Vec<SmallName>,
) -> bool {
    if is_literal_expr(expr) {
        return true;
    }
    let Some(name) = element_var(expr) else {
        return false;
    };
    if name != primary && !extra_vars.contains(name) {
        extra_vars.push(name.clone());
    }
    true
}

/// How `Expr::Parameter` leaves are validated for raise-freedom.
#[derive(Clone, Copy)]
enum ParamPolicy<'a> {
    /// Plan-time (ADR-0308): the runtime rejects any missing statement
    /// parameter up front before execution begins, so reading a parameter leaf
    /// cannot raise per row.
    ValidatedAtOpen,
    /// Execution-time with a concrete parameter map: a parameter leaf is
    /// raise-free only when present in `params` (`Expr::seek_value`), so an
    /// unbound parameter stays on the general path that raises on it.
    BoundIn(&'a BTreeMap<String, Value>),
}

/// The one parameter-leaf raise-safety policy every operand classifier shares.
/// Under [`ParamPolicy::ValidatedAtOpen`] (ADR-0308), missing parameters are
/// rejected before any clause executes; under [`ParamPolicy::BoundIn`], the
/// concrete map must carry the name.
fn parameter_is_raise_free(expr: &Expr, policy: ParamPolicy<'_>) -> bool {
    match policy {
        ParamPolicy::ValidatedAtOpen => true,
        ParamPolicy::BoundIn(params) => expr.seek_value(params).is_some(),
    }
}

/// Variable-kind lookup and parameter policy shared by every predicate and
/// operand classifier in this module.
struct SafetyScope<'a> {
    kind: &'a dyn Fn(&SmallName) -> Option<BindingKind>,
    params: ParamPolicy<'a>,
}

impl SafetyScope<'_> {
    fn is_element(&self, name: &SmallName) -> bool {
        (self.kind)(name) == Some(BindingKind::Element)
    }

    fn is_path(&self, name: &SmallName) -> bool {
        (self.kind)(name) == Some(BindingKind::Path)
    }

    fn is_element_list(&self, name: &SmallName) -> bool {
        (self.kind)(name) == Some(BindingKind::ElementList)
    }
}

fn with_elements_only<R>(
    is_element: impl Fn(&SmallName) -> bool,
    params: ParamPolicy<'_>,
    f: impl FnOnce(&SafetyScope<'_>) -> R,
) -> R {
    let kind = |name: &SmallName| is_element(name).then_some(BindingKind::Element);
    f(&SafetyScope {
        kind: &kind,
        params,
    })
}

fn with_str_elements_only<R>(
    own: impl Fn(&str) -> bool,
    params: ParamPolicy<'_>,
    f: impl FnOnce(&SafetyScope<'_>) -> R,
) -> R {
    with_elements_only(|name| name.with_str(&own), params, f)
}

/// Whether a `MATCH … WHERE` predicate cannot raise on any row whose pattern
/// binds every variable in `vars` to a live node or relationship, checking
/// parameter leaves against `params`.
pub fn where_cannot_fail_over_vars(
    predicate: &Expr,
    vars: &[&SmallName],
    params: &BTreeMap<String, Value>,
) -> bool {
    with_elements_only(
        |name| vars.contains(&name),
        ParamPolicy::BoundIn(params),
        |scope| cannot_raise_in(predicate, scope),
    )
}

/// Whether a `MATCH … WHERE` predicate cannot raise on any node `var` scans:
/// delegates to [`where_cannot_fail_over_vars`] over `&[var]`.
pub fn where_cannot_fail(
    predicate: &Expr,
    var: &SmallName,
    params: &BTreeMap<String, Value>,
) -> bool {
    where_cannot_fail_over_vars(predicate, &[var], params)
}

fn properties_cannot_raise(props: &Expr, scope: &SafetyScope<'_>) -> bool {
    matches!(props, Expr::Map(entries) if entries.iter().all(|(_, v)| safe_operand(v, scope)))
}

fn element_constraints_cannot_raise_in(
    label_expr: Option<&LabelExpr>,
    properties: Option<&Expr>,
    where_clause: Option<&Expr>,
    scope: &SafetyScope<'_>,
) -> bool {
    label_expr.is_none_or(LabelExpr::is_dynamic_free)
        && properties.is_none_or(|p| properties_cannot_raise(p, scope))
        && where_clause.is_none_or(|w| cannot_raise_in(w, scope))
}

/// Binding kind of a variable declared locally inside a quantified path
/// pattern's iteration body (`((u)-[r]->(v) WHERE ...){m,n}`): within each
/// iteration, `u` and `v` are live single nodes and plain `r` is a live single
/// relationship, even though outside the QPP they are exposed as group lists.
fn qpp_local_kind(elements: &[PatternElement], name: &SmallName) -> Option<BindingKind> {
    for element in elements {
        match element {
            PatternElement::Node(node) if node.variable.as_ref() == Some(name) => {
                return Some(BindingKind::Element);
            }
            PatternElement::Relationship(rel) if rel.variable.as_ref() == Some(name) => {
                return Some(rel_binding_kind(rel));
            }
            _ => {}
        }
    }
    None
}

fn pattern_element_cannot_raise(element: &PatternElement, scope: &SafetyScope<'_>) -> bool {
    match element {
        PatternElement::Node(node) => element_constraints_cannot_raise_in(
            node.label_expr.as_ref(),
            node.properties.as_ref(),
            node.where_clause.as_ref(),
            scope,
        ),
        PatternElement::Relationship(rel) => element_constraints_cannot_raise_in(
            rel.type_expr.as_ref(),
            rel.properties.as_ref(),
            rel.where_clause.as_ref(),
            scope,
        ),
        PatternElement::Quantified(qpp) => {
            let inner_kind = |name: &SmallName| {
                qpp_local_kind(&qpp.elements, name).or_else(|| (scope.kind)(name))
            };
            let inner = SafetyScope {
                kind: &inner_kind,
                params: scope.params,
            };
            qpp.where_clause
                .as_ref()
                .is_none_or(|w| cannot_raise_in(w, &inner))
                && qpp
                    .elements
                    .iter()
                    .all(|elem| pattern_element_cannot_raise(elem, &inner))
        }
    }
}

fn path_pattern_cannot_raise(pattern: &PathPattern, scope: &SafetyScope<'_>) -> bool {
    pattern
        .where_clause
        .as_deref()
        .is_none_or(|w| cannot_raise_in(w, scope))
        && pattern.nodes.iter().all(|n| {
            element_constraints_cannot_raise_in(
                n.label_expr.as_ref(),
                n.properties.as_ref(),
                n.where_clause.as_ref(),
                scope,
            )
        })
        && pattern.rels.iter().all(|r| {
            element_constraints_cannot_raise_in(
                r.type_expr.as_ref(),
                r.properties.as_ref(),
                r.where_clause.as_ref(),
                scope,
            )
        })
        && pattern
            .elements
            .iter()
            .all(|e| pattern_element_cannot_raise(e, scope))
}

/// Whether an element's constraints (dynamic-free label/type expression,
/// raise-free property map entries, and raise-free inline `WHERE`) cannot
/// raise over proven single-hop element variables `own` (ADR-0308 parameter
/// policy). Shared by bare-node absorption and shortest-route QPP admission.
pub fn element_constraints_cannot_raise(
    label_expr: Option<&LabelExpr>,
    properties: Option<&Expr>,
    where_clause: Option<&Expr>,
    own: impl Fn(&str) -> bool,
) -> bool {
    with_str_elements_only(own, ParamPolicy::ValidatedAtOpen, |scope| {
        element_constraints_cannot_raise_in(label_expr, properties, where_clause, scope)
    })
}

/// Whether a bare node pattern's own constraints (dynamic-free labels,
/// raise-free property map entries, and no inline `WHERE` — or a raise-free
/// one) cannot raise on their own without needing any outer binding kinds.
pub fn bare_node_constraints_cannot_raise(node: &NodePattern) -> bool {
    element_constraints_cannot_raise(
        node.label_expr.as_ref(),
        node.properties.as_ref(),
        node.where_clause.as_ref(),
        |_| false,
    )
}

/// How a predicate expression may fail when evaluated over proven variable
/// kinds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PredicateSafety {
    /// Never raises a runtime error regardless of property types, and always
    /// evaluates to `Bool` or `Null`.
    RaiseFree,
    /// May only raise `InvalidArgumentType` on a non-boolean own-variable
    /// property value (`x.ok`, `NOT x.bad`, and `AND`/`OR`/`XOR` over them).
    BoolPropOnly,
    /// May raise arbitrary runtime errors (division by zero, arithmetic type
    /// errors, external variable reads, etc.).
    Fallible,
}

impl PredicateSafety {
    fn raise_free_if(ok: bool) -> Self {
        if ok {
            Self::RaiseFree
        } else {
            Self::Fallible
        }
    }

    fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Fallible, _) | (_, Self::Fallible) => Self::Fallible,
            (Self::BoolPropOnly, _) | (_, Self::BoolPropOnly) => Self::BoolPropOnly,
            (Self::RaiseFree, Self::RaiseFree) => Self::RaiseFree,
        }
    }
}

/// Whether `e` can be evaluated to a value without raising under `scope` — the
/// one operand grammar every safety entry point in this module delegates to.
fn safe_operand(e: &Expr, scope: &SafetyScope<'_>) -> bool {
    match e {
        e if is_literal_expr(e) => true,
        Expr::Parameter(_) => parameter_is_raise_free(e, scope.params),
        // Reading an in-scope variable is a row lookup, never a store access.
        Expr::Variable(_) => true,
        // Single-hop property read of a proven live node/relationship never
        // raises (missing key -> null).
        Expr::Property { .. } => property_root_variable(e).is_some_and(|v| scope.is_element(v)),
        // `id(node_or_rel)` and `length(path)` never raise on their proven
        // kinds or on null.
        Expr::Function { .. } => {
            id_call_variable(e).is_some_and(|v| scope.is_element(v))
                || unary_fn_variable(e, "length").is_some_and(|v| scope.is_path(v))
        }
        _ => false,
    }
}

/// Whether `e` is a raise-free RHS for `BinaryOp::In`: must never evaluate to
/// a non-list container (`Map`, `Vector`, `Node`, `Relationship`, `Path`,
/// `Bytes`, `Point`, `Uuid`), which raises `InvalidArgumentType` in `in_op`.
/// Derives the scalar literal set from [`is_literal_expr`], narrowing only
/// `Expr::RuntimeValue` to non-container or list values. Parameters are
/// rejected because their runtime type is unknown at plan time.
fn safe_in_rhs(e: &Expr, scope: &SafetyScope<'_>) -> bool {
    match e {
        Expr::List(xs) => xs.iter().all(|item| safe_operand(item, scope)),
        Expr::RuntimeValue(v) => matches!(
            v,
            Value::Null
                | Value::List(_)
                | Value::Bool(_)
                | Value::Int(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Temporal(_)
        ),
        other => is_literal_expr(other),
    }
}

/// Whether `list` in a quantifier (`ALL`/`ANY`/`NONE`/`SINGLE`) is a proven
/// list of live graph elements (`nodes(p)`, `relationships(p)` over a path
/// variable, or a variable-length relationship list variable).
fn is_proven_element_list(list: &Expr, scope: &SafetyScope<'_>) -> bool {
    unary_fn_variable(list, "nodes").is_some_and(|p| scope.is_path(p))
        || unary_fn_variable(list, "relationships").is_some_and(|p| scope.is_path(p))
        || matches!(list, Expr::Variable(r) if scope.is_element_list(r))
}

/// Single recursive classifier over `Expr` from which
/// [`where_cannot_fail_over_vars`], [`cannot_raise_over`], [`cannot_raise_in`],
/// and [`is_boolean_prop_predicate`] are all derived.
fn classify_predicate(expr: &Expr, scope: &SafetyScope<'_>) -> PredicateSafety {
    match expr {
        Expr::Null | Expr::Bool(_) => PredicateSafety::RaiseFree,
        Expr::Property { .. } => {
            if property_root_variable(expr).is_some_and(|v| scope.is_element(v)) {
                PredicateSafety::BoolPropOnly
            } else {
                PredicateSafety::Fallible
            }
        }
        Expr::Unary {
            op: UnaryOp::IsNull | UnaryOp::IsNotNull,
            expr,
        } => PredicateSafety::raise_free_if(safe_operand(expr, scope)),
        Expr::Unary {
            op: UnaryOp::Not,
            expr,
        } => classify_predicate(expr, scope),
        Expr::Binary {
            op: BinaryOp::And | BinaryOp::Or | BinaryOp::Xor,
            left,
            right,
        } => classify_predicate(left, scope).combine(classify_predicate(right, scope)),
        // Every comparison / string-match operator in `is_pred_op` except `In`
        // (handled below with RHS container checks) and `Regex` (can raise
        // `InvalidRegex` or type errors, so stays `Fallible`).
        Expr::Binary { op, left, right }
            if is_pred_op(*op) && !matches!(*op, BinaryOp::In | BinaryOp::Regex) =>
        {
            PredicateSafety::raise_free_if(safe_operand(left, scope) && safe_operand(right, scope))
        }
        Expr::Binary {
            op: BinaryOp::In,
            left,
            right,
        } => PredicateSafety::raise_free_if(safe_operand(left, scope) && safe_in_rhs(right, scope)),
        Expr::LabelPredicate {
            expr,
            label_expr,
            strict,
        } => {
            let subject_ok = if *strict {
                matches!(expr.as_ref(), Expr::Variable(v) if scope.is_element(v))
            } else {
                safe_operand(expr, scope)
            };
            PredicateSafety::raise_free_if(label_expr.is_dynamic_free() && subject_ok)
        }
        Expr::IsType { expr, .. } => PredicateSafety::raise_free_if(safe_operand(expr, scope)),
        Expr::ChronoCompare { left, right, .. } => {
            PredicateSafety::raise_free_if(safe_operand(left, scope) && safe_operand(right, scope))
        }
        Expr::Quantifier {
            ident,
            list,
            predicate,
            ..
        } => {
            let ident_is_element = if is_proven_element_list(list, scope) {
                true
            } else if matches!(list.as_ref(), Expr::List(xs) if xs.iter().all(|x| safe_operand(x, scope)))
            {
                false
            } else {
                return PredicateSafety::Fallible;
            };
            let inner_kind = |name: &SmallName| {
                if ident == name {
                    ident_is_element.then_some(BindingKind::Element)
                } else {
                    (scope.kind)(name)
                }
            };
            let inner = SafetyScope {
                kind: &inner_kind,
                params: scope.params,
            };
            PredicateSafety::raise_free_if(
                classify_predicate(predicate, &inner) == PredicateSafety::RaiseFree,
            )
        }
        _ => PredicateSafety::Fallible,
    }
}

/// Whether evaluating the predicate `conjunct` can never raise, over `scope`
/// (no row in hand): a boolean-typed expression whose operands and operators
/// are all raise-free (boolean literal/null, `IS NULL`/`IS NOT NULL`,
/// `IS :: TYPE`, dynamic-free label predicate, comparison / string-match /
/// chronological operators, `IN` over a literal list or scalar/null literal,
/// quantifiers over proven element lists or literal lists with raise-free
/// inner predicates, and `NOT`/`AND`/`OR`/`XOR` over such). A bare variable or
/// property in predicate position raises on a non-boolean; so do arithmetic,
/// regex, `IN $param`, dynamic labels, general functions, subscripts, and
/// subqueries.
fn cannot_raise_in(conjunct: &Expr, scope: &SafetyScope<'_>) -> bool {
    classify_predicate(conjunct, scope) == PredicateSafety::RaiseFree
}

/// Convenience wrapper over [`cannot_raise_in`] for scopes that prove only
/// single-hop element variables (`own`, ADR-0308 parameter policy).
pub fn cannot_raise_over(conjunct: &Expr, own: impl Fn(&str) -> bool) -> bool {
    with_str_elements_only(own, ParamPolicy::ValidatedAtOpen, |scope| {
        cannot_raise_in(conjunct, scope)
    })
}

/// Whether `expr` is a boolean-valued predicate built only from raise-free
/// predicates ([`cannot_raise_over`]) and own-variable property reads
/// (`x.ok`, `NOT x.bad`, and `AND`/`OR`/`XOR` combinations). Such predicates
/// can only raise `InvalidArgumentType` on a non-boolean property value, so
/// evaluating strictly forward from `start` preserves exact error semantics.
pub fn is_boolean_prop_predicate(expr: &Expr, own: impl Fn(&str) -> bool) -> bool {
    with_str_elements_only(own, ParamPolicy::ValidatedAtOpen, |scope| {
        classify_predicate(expr, scope) != PredicateSafety::Fallible
    })
}

#[cfg(test)]
#[path = "../expr_safety_tests.rs"]
mod tests;
