//! Safe-mode narrowing vocabulary over lowered IR (ADR-1009): one canonical
//! definition of what narrows a pattern element or variable, shared by the
//! unique-key lookup exemption in `relate-front` and the whole-store-write
//! provenance analysis in `relate-planner` so the two can never drift apart.

use std::collections::HashSet;

use relate_names::SmallName;

use crate::ast::{
    is_pred_op, var_prop, BinaryOp, Clause, Expr, LabelExpr, NodePattern, PathPattern,
    PatternElement, Query, RelPattern, UnaryOp,
};
use crate::expr_safety::id_call_variable;
use crate::walk::expr_vars;

/// What a label/type expression or pattern element proves about the matched
/// population: statically narrowed, dynamically unknown (`$(...)`), or
/// unconstrained (`whole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LabelNarrowing {
    Narrowed,
    Unknown,
    Whole,
}

/// Classify a label or relationship-type expression:
/// - a positive static label, a conjunction with a positive static label, or a
///   disjunction whose every arm is positively narrowed → [`LabelNarrowing::Narrowed`];
/// - a dynamic label expression `$(...)` with no positive static conjunct →
///   [`LabelNarrowing::Unknown`];
/// - wildcard (`%`), negation (`!L`), or an empty expression → [`LabelNarrowing::Whole`].
pub fn classify_label_expr(expr: &LabelExpr) -> LabelNarrowing {
    match expr {
        LabelExpr::Label(_) => LabelNarrowing::Narrowed,
        LabelExpr::Wildcard | LabelExpr::Not(_) => LabelNarrowing::Whole,
        LabelExpr::Dynamic { .. } => LabelNarrowing::Unknown,
        LabelExpr::And(terms) => {
            if terms
                .iter()
                .any(|term| classify_label_expr(term) == LabelNarrowing::Narrowed)
            {
                LabelNarrowing::Narrowed
            } else if terms
                .iter()
                .any(|term| classify_label_expr(term) == LabelNarrowing::Unknown)
            {
                LabelNarrowing::Unknown
            } else {
                LabelNarrowing::Whole
            }
        }
        LabelExpr::Or(terms) => {
            if terms.is_empty() {
                return LabelNarrowing::Whole;
            }
            let mut worst = LabelNarrowing::Narrowed;
            for term in terms {
                worst = worst.max(classify_label_expr(term));
            }
            worst
        }
    }
}

/// Whether `expr` references `var` anywhere (as a free variable).
pub fn expr_references_var(expr: &Expr, var: &SmallName) -> bool {
    let mut vars = HashSet::new();
    expr_vars(expr, &mut vars);
    var.with_str(|name| vars.contains(name))
}

/// Whether an equality RHS disqualifies a unique-key lookup exemption:
/// it references the matched node variable itself (`p.code = p.other`), or
/// embeds a graph-reading expression (`PatternPred`, `EXISTS`/`COUNT`/`COLLECT`
/// subquery — pattern comprehensions lower to `CollectSubquery`).
pub fn rhs_disqualifies_unique_key(expr: &Expr, var: Option<&SmallName>) -> bool {
    if var.is_some_and(|v| expr_references_var(expr, v)) {
        return true;
    }
    expr_contains_graph_read(expr)
}

fn expr_contains_graph_read(expr: &Expr) -> bool {
    match expr {
        Expr::PatternPred { .. }
        | Expr::ShortestPath { .. }
        | Expr::ExistsSubquery { .. }
        | Expr::CountSubquery { .. }
        | Expr::CollectSubquery { .. } => true,
        Expr::Null
        | Expr::Bool(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::String(_)
        | Expr::Parameter(_)
        | Expr::Variable(_)
        | Expr::Star
        | Expr::RuntimeValue(_)
        | Expr::CountStar
        | Expr::CaseOperand
        | Expr::DistanceMetric(_) => false,
        Expr::Property { expr, .. }
        | Expr::Unary { expr, .. }
        | Expr::IsType { expr, .. }
        | Expr::IsNormalized { expr, .. } => expr_contains_graph_read(expr),
        Expr::LabelPredicate { expr, .. } => expr_contains_graph_read(expr),
        Expr::DynamicProperty { expr, key } => {
            expr_contains_graph_read(expr) || expr_contains_graph_read(key)
        }
        Expr::Binary { left, right, .. } | Expr::ChronoCompare { left, right, .. } => {
            expr_contains_graph_read(left) || expr_contains_graph_read(right)
        }
        Expr::Map(entries) => entries.iter().any(|(_, v)| expr_contains_graph_read(v)),
        Expr::List(items) | Expr::PathConstruct { elements: items } => {
            items.iter().any(expr_contains_graph_read)
        }
        Expr::Function { args, .. } => args.iter().any(expr_contains_graph_read),
        Expr::Case {
            operand,
            when_then,
            else_expr,
        } => {
            operand.as_deref().is_some_and(expr_contains_graph_read)
                || when_then
                    .iter()
                    .any(|(w, t)| expr_contains_graph_read(w) || expr_contains_graph_read(t))
                || else_expr.as_deref().is_some_and(expr_contains_graph_read)
        }
        Expr::Subscript { expr, index } => {
            expr_contains_graph_read(expr) || expr_contains_graph_read(index)
        }
        Expr::Slice { expr, start, end } => {
            expr_contains_graph_read(expr)
                || start.as_deref().is_some_and(expr_contains_graph_read)
                || end.as_deref().is_some_and(expr_contains_graph_read)
        }
        Expr::ListComp {
            list,
            predicate,
            projection,
            ..
        } => {
            expr_contains_graph_read(list)
                || predicate.as_deref().is_some_and(expr_contains_graph_read)
                || expr_contains_graph_read(projection)
        }
        Expr::MapComp {
            source,
            predicate,
            key_expr,
            value_expr,
            ..
        } => {
            expr_contains_graph_read(source)
                || predicate.as_deref().is_some_and(expr_contains_graph_read)
                || expr_contains_graph_read(key_expr)
                || expr_contains_graph_read(value_expr)
        }
        Expr::Quantifier {
            list, predicate, ..
        } => expr_contains_graph_read(list) || expr_contains_graph_read(predicate),
        Expr::Reduce {
            initial,
            list,
            expression,
            ..
        } => {
            expr_contains_graph_read(initial)
                || expr_contains_graph_read(list)
                || expr_contains_graph_read(expression)
        }
        Expr::AllReduce {
            initial,
            list,
            expression,
            predicate,
            ..
        } => {
            expr_contains_graph_read(initial)
                || expr_contains_graph_read(list)
                || expr_contains_graph_read(expression)
                || expr_contains_graph_read(predicate)
        }
        Expr::MapProjection { expr, items } => {
            expr_contains_graph_read(expr)
                || items.iter().any(|item| match item {
                    crate::ast::MapProjectionItem::KeyValue { value, .. } => {
                        expr_contains_graph_read(value)
                    }
                    crate::ast::MapProjectionItem::Property { .. }
                    | crate::ast::MapProjectionItem::Variable { .. }
                    | crate::ast::MapProjectionItem::AllProperties => false,
                })
        }
    }
}

/// Collect property keys of `var` pinned by top-level `AND`-conjuncted
/// equalities (`var.k = rhs` or `rhs = var.k`) whose `rhs` does not disqualify
/// a unique-key lookup.
pub fn collect_equality_pinned_props(expr: &Expr, var: &SmallName, out: &mut HashSet<SmallName>) {
    match expr {
        Expr::Binary {
            op: BinaryOp::And,
            left,
            right,
        } => {
            collect_equality_pinned_props(left, var, out);
            collect_equality_pinned_props(right, var, out);
        }
        Expr::Binary {
            op: BinaryOp::Eq,
            left,
            right,
        } => {
            let (prop, value) = match (
                var_prop(left).filter(|(v, _)| *v == var),
                var_prop(right).filter(|(v, _)| *v == var),
            ) {
                (Some((_, prop)), _) => (prop, right.as_ref()),
                (None, Some((_, prop))) => (prop, left.as_ref()),
                (None, None) => return,
            };
            if !rhs_disqualifies_unique_key(value, Some(var)) {
                out.insert(prop.clone());
            }
        }
        _ => {}
    }
}

/// Extract the required labels and equality-pinned properties of a single-node
/// `MATCH` pattern for the unique-key lookup exemption (ADR-1009).
pub fn unique_key_node_labels_and_props(
    node: &NodePattern,
    path_where: Option<&Expr>,
    match_where: Option<&Expr>,
) -> (Vec<SmallName>, HashSet<SmallName>) {
    let required_labels = match &node.label_expr {
        Some(le) => le.positive_base_labels(),
        None => node.label_names().cloned().collect(),
    };
    let mut pinned_props = HashSet::new();
    let var = node.variable.as_ref();
    if let Some(Expr::Map(entries)) = &node.properties {
        for (prop, rhs) in entries {
            if !rhs_disqualifies_unique_key(rhs, var) {
                pinned_props.insert(SmallName::from_name(prop));
            }
        }
    }
    if let Some(var) = var {
        for w in [node.where_clause.as_ref(), path_where, match_where]
            .into_iter()
            .flatten()
        {
            collect_equality_pinned_props(w, var, &mut pinned_props);
        }
    }
    (required_labels, pinned_props)
}

/// Whether `properties` is a non-empty literal map with at least one entry not
/// derived from `var`.
fn map_narrows_var(properties: Option<&Expr>, var: Option<&SmallName>) -> bool {
    let Some(Expr::Map(entries)) = properties else {
        return false;
    };
    entries
        .iter()
        .any(|(_, rhs)| var.is_none_or(|v| !expr_references_var(rhs, v)))
}

/// Classify a `NodePattern`'s own local narrowing (label expression, property
/// map, inline `WHERE`).
pub fn node_pattern_narrowing(node: &NodePattern) -> LabelNarrowing {
    if map_narrows_var(node.properties.as_ref(), node.variable.as_ref()) {
        return LabelNarrowing::Narrowed;
    }
    if let (Some(var), Some(w)) = (&node.variable, &node.where_clause) {
        if predicate_narrows_var(w, var) {
            return LabelNarrowing::Narrowed;
        }
    }
    match &node.label_expr {
        Some(le) => classify_label_expr(le),
        None if !node.labels.is_empty() => LabelNarrowing::Narrowed,
        None => LabelNarrowing::Whole,
    }
}

/// Classify a `RelPattern`'s own local narrowing (type expression, property
/// map, inline `WHERE`).
pub fn rel_pattern_narrowing(rel: &RelPattern) -> LabelNarrowing {
    if map_narrows_var(rel.properties.as_ref(), rel.variable.as_ref()) {
        return LabelNarrowing::Narrowed;
    }
    if let (Some(var), Some(w)) = (&rel.variable, &rel.where_clause) {
        if predicate_narrows_var(w, var) {
            return LabelNarrowing::Narrowed;
        }
    }
    match &rel.type_expr {
        Some(te) => classify_label_expr(te),
        None if !rel.types.is_empty() => LabelNarrowing::Narrowed,
        None => LabelNarrowing::Whole,
    }
}

/// Whether `expr` is `id(var)` or `elementId(var)`.
fn is_identity_call_on(expr: &Expr, var: &SmallName) -> bool {
    if id_call_variable(expr) == Some(var) {
        return true;
    }
    let Expr::Function { name, args, .. } = expr else {
        return false;
    };
    if args.len() != 1 || *name != "elementId" {
        return false;
    }
    matches!(&args[0], Expr::Variable(v) if v == var)
}

/// Whether `expr` reads a property of `var` (possibly nested inside a scalar
/// expression such as `toLower(var.name)` or `size(var.tags)`). Reading bare
/// `var` itself (`var IS NOT NULL`, `id(var)`) does NOT count.
fn expr_reads_var_property(expr: &Expr, var: &SmallName) -> bool {
    match expr {
        Expr::Property { expr: inner, .. } => {
            matches!(inner.as_ref(), Expr::Variable(v) if v == var)
                || expr_reads_var_property(inner, var)
        }
        Expr::DynamicProperty { expr: inner, key } => {
            (matches!(inner.as_ref(), Expr::Variable(v) if v == var)
                && !expr_references_var(key, var))
                || expr_reads_var_property(inner, var)
        }
        Expr::Unary { expr: inner, .. }
        | Expr::Subscript { expr: inner, .. }
        | Expr::Slice { expr: inner, .. } => expr_reads_var_property(inner, var),
        Expr::Binary { left, right, .. } => {
            expr_reads_var_property(left, var) || expr_reads_var_property(right, var)
        }
        Expr::Function { args, .. } => args.iter().any(|a| expr_reads_var_property(a, var)),
        Expr::Case {
            operand,
            when_then,
            else_expr,
        } => {
            operand
                .as_deref()
                .is_some_and(|e| expr_reads_var_property(e, var))
                || when_then.iter().any(|(w, t)| {
                    expr_reads_var_property(w, var) || expr_reads_var_property(t, var)
                })
                || else_expr
                    .as_deref()
                    .is_some_and(|e| expr_reads_var_property(e, var))
        }
        _ => false,
    }
}

/// Flatten nested `OR` arms into `out`.
fn collect_or_arms<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    if let Expr::Binary {
        op: BinaryOp::Or,
        left,
        right,
    } = expr
    {
        collect_or_arms(left, out);
        collect_or_arms(right, out);
    } else {
        out.push(expr);
    }
}

/// Whether `a` and `b` are a complementary pair (`x IS NULL` / `x IS NOT NULL`,
/// `c` / `NOT c`, or `x IS :: T` / `x IS NOT :: T`).
fn is_complementary_pair(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (
            Expr::Unary {
                op: UnaryOp::IsNull,
                expr: x,
            },
            Expr::Unary {
                op: UnaryOp::IsNotNull,
                expr: y,
            },
        )
        | (
            Expr::Unary {
                op: UnaryOp::IsNotNull,
                expr: x,
            },
            Expr::Unary {
                op: UnaryOp::IsNull,
                expr: y,
            },
        ) => x == y,
        (
            c,
            Expr::Unary {
                op: UnaryOp::Not,
                expr: d,
            },
        )
        | (
            Expr::Unary {
                op: UnaryOp::Not,
                expr: d,
            },
            c,
        ) => c == d.as_ref(),
        (
            Expr::IsType {
                expr: x,
                type_expr: t1,
                negated: n1,
            },
            Expr::IsType {
                expr: y,
                type_expr: t2,
                negated: n2,
            },
        ) => x == y && t1 == t2 && n1 != n2,
        _ => false,
    }
}

/// Whether `expr` (a `WHERE` predicate) narrows `var` according to ADR-1009:
/// - positive static label requirement (`var:P`, `var:P&Q`, `var:P|Q`);
/// - property predicate against a value not derived from `var` (any polarity,
///   null tests included);
/// - `=` or `IN` on `id(var)` / `elementId(var)` (not ranges or negated);
/// - a narrowed pattern predicate or `EXISTS` subquery touching `var`;
/// - `AND` when either conjunct narrows; `OR` when every arm narrows and no
///   two arms form a complementary pair.
pub fn predicate_narrows_var(expr: &Expr, var: &SmallName) -> bool {
    match expr {
        Expr::Binary {
            op: BinaryOp::And,
            left,
            right,
        } => predicate_narrows_var(left, var) || predicate_narrows_var(right, var),
        Expr::Binary {
            op: BinaryOp::Or, ..
        } => {
            let mut arms = Vec::new();
            collect_or_arms(expr, &mut arms);
            if !arms.iter().all(|arm| predicate_narrows_var(arm, var)) {
                return false;
            }
            for i in 0..arms.len() {
                for j in (i + 1)..arms.len() {
                    if is_complementary_pair(arms[i], arms[j]) {
                        return false;
                    }
                }
            }
            true
        }
        Expr::Unary {
            op: UnaryOp::Not,
            expr: inner,
        } => match inner.as_ref() {
            Expr::LabelPredicate { .. } => false,
            Expr::Binary {
                op: BinaryOp::Eq | BinaryOp::In,
                left,
                right,
            } if is_identity_call_on(left, var) || is_identity_call_on(right, var) => false,
            other => predicate_narrows_var(other, var),
        },
        Expr::LabelPredicate {
            expr: target,
            label_expr,
            ..
        } => {
            matches!(target.as_ref(), Expr::Variable(v) if v == var)
                && classify_label_expr(label_expr) == LabelNarrowing::Narrowed
        }
        Expr::Unary {
            op: UnaryOp::IsNull | UnaryOp::IsNotNull,
            expr: inner,
        } => expr_reads_var_property(inner, var),
        Expr::IsType { expr: inner, .. } | Expr::IsNormalized { expr: inner, .. } => {
            expr_reads_var_property(inner, var)
        }
        Expr::Binary { op, left, right } if is_pred_op(*op) => {
            let prop_narrow = (expr_reads_var_property(left, var)
                && !expr_references_var(right, var))
                || (expr_reads_var_property(right, var) && !expr_references_var(left, var));
            if prop_narrow {
                return true;
            }
            match op {
                BinaryOp::Eq => {
                    (is_identity_call_on(left, var) && !expr_references_var(right, var))
                        || (is_identity_call_on(right, var) && !expr_references_var(left, var))
                }
                BinaryOp::In => is_identity_call_on(left, var) && !expr_references_var(right, var),
                _ => false,
            }
        }
        Expr::ChronoCompare { left, right, .. } => {
            (expr_reads_var_property(left, var) && !expr_references_var(right, var))
                || (expr_reads_var_property(right, var) && !expr_references_var(left, var))
        }
        Expr::Property { .. } | Expr::DynamicProperty { .. } => expr_reads_var_property(expr, var),
        Expr::PatternPred { path } => path_narrows_outer_var(path, var),
        Expr::ExistsSubquery { query, .. } => exists_query_narrows_outer_var(query, var),
        _ => false,
    }
}

/// Whether `path` mentions `var` and carries a local narrowing on any of its
/// elements or its path-level `WHERE`.
fn path_narrows_outer_var(path: &PathPattern, var: &SmallName) -> bool {
    if !crate::walk::path_pattern_vars(path).any(|v| v == var) {
        return false;
    }
    path_has_local_narrowing(path)
}

/// Whether any element (or path-level `WHERE`) of `path` is locally narrowed.
pub fn path_has_local_narrowing(path: &PathPattern) -> bool {
    if let Some(w) = &path.where_clause {
        if path_where_narrows_any_var(path, w) {
            return true;
        }
    }
    if !path.elements.is_empty() {
        elements_have_local_narrowing(&path.elements)
    } else {
        path.nodes
            .iter()
            .any(|n| node_pattern_narrowing(n) == LabelNarrowing::Narrowed)
            || path
                .rels
                .iter()
                .any(|r| rel_pattern_narrowing(r) == LabelNarrowing::Narrowed)
    }
}

fn elements_have_local_narrowing(elements: &[PatternElement]) -> bool {
    elements.iter().any(|el| match el {
        PatternElement::Node(n) => node_pattern_narrowing(n) == LabelNarrowing::Narrowed,
        PatternElement::Relationship(r) => rel_pattern_narrowing(r) == LabelNarrowing::Narrowed,
        PatternElement::Quantified(q) => {
            q.where_clause.as_ref().is_some_and(|w| {
                let mut vars = Vec::new();
                collect_element_var_names(&q.elements, &mut vars);
                vars.iter().any(|v| predicate_narrows_var(w, v))
            }) || elements_have_local_narrowing(&q.elements)
        }
    })
}

fn collect_element_var_names<'a>(elements: &'a [PatternElement], out: &mut Vec<&'a SmallName>) {
    for el in elements {
        match el {
            PatternElement::Node(n) => {
                if let Some(v) = &n.variable {
                    out.push(v);
                }
            }
            PatternElement::Relationship(r) => {
                if let Some(v) = &r.variable {
                    out.push(v);
                }
            }
            PatternElement::Quantified(q) => {
                collect_element_var_names(&q.elements, out);
            }
        }
    }
}

fn path_where_narrows_any_var(path: &PathPattern, w: &Expr) -> bool {
    let mut vars = Vec::new();
    if !path.elements.is_empty() {
        collect_element_var_names(&path.elements, &mut vars);
    } else {
        for n in &path.nodes {
            if let Some(v) = &n.variable {
                vars.push(v);
            }
        }
        for r in &path.rels {
            if let Some(v) = &r.variable {
                vars.push(v);
            }
        }
    }
    vars.iter().any(|v| predicate_narrows_var(w, v))
}

fn exists_query_narrows_outer_var(query: &Query, var: &SmallName) -> bool {
    query.parts.iter().any(|part| {
        part.clauses.iter().any(|clause| match clause {
            Clause::Match {
                optional: false,
                patterns,
                where_clause,
                ..
            } => {
                where_clause
                    .as_ref()
                    .is_some_and(|w| predicate_narrows_var(w, var))
                    || patterns.iter().any(|p| path_narrows_outer_var(p, var))
            }
            _ => false,
        })
    })
}
