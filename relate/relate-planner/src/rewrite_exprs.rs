//! Shared expression traversal over IR clauses, patterns, label expressions,
//! and `SET`/`REMOVE` items. Used by `const_with` and `path_length` so neither
//! duplicates the IR-tree descent.

use relate_ir::{
    Clause, Expr, LabelExpr, NodePattern, PathPattern, PatternElement, QuantifiedPathPattern,
    RelPattern, RemoveItem, SetItem,
};
use relate_names::SmallName;

/// Per-pass hooks for [`rewrite_non_projection_clause`].
pub(crate) trait ClauseRewriter {
    /// Whether `name` collides with a variable being rewritten (so re-binding
    /// it in a downstream clause declines the rewrite).
    fn name_conflicts(&self, name: &SmallName) -> bool;

    fn write_target_ok(&self, target: &Expr) -> bool {
        !relate_ir::root_variable(target).is_some_and(|v| self.name_conflicts(v))
    }

    fn pattern_binds_conflict(&self, pattern: &PathPattern) -> bool {
        relate_ir::pattern_anchor_variables(pattern)
            .iter()
            .any(|name| self.name_conflicts(name))
    }

    fn rewrite_expr(&mut self, expr: &mut Expr) -> bool;
}

/// Read-only counterpart of [`ClauseRewriter`] for [`visit_non_projection_clause`],
/// letting a pass validate a clause tail before mutating in place (zero cloning).
pub(crate) trait ClauseValidator {
    fn name_conflicts(&self, name: &SmallName) -> bool;

    fn write_target_ok(&self, target: &Expr) -> bool {
        !relate_ir::root_variable(target).is_some_and(|v| self.name_conflicts(v))
    }

    fn pattern_binds_conflict(&self, pattern: &PathPattern) -> bool {
        relate_ir::pattern_anchor_variables(pattern)
            .iter()
            .any(|name| self.name_conflicts(name))
    }

    fn visit_expr(&mut self, expr: &Expr) -> bool;
}

/// Rewrite every expression in a non-projection (`With`/`Return`) clause.
/// Callers handle `Clause::With` and `Clause::Return` themselves and delegate
/// every other `Clause` variant here.
pub(crate) fn rewrite_non_projection_clause(
    clause: &mut Clause,
    rewriter: &mut impl ClauseRewriter,
) -> bool {
    match clause {
        Clause::Match {
            patterns,
            where_clause,
            search,
            ..
        } => {
            search.is_none()
                && !patterns.iter().any(|p| rewriter.pattern_binds_conflict(p))
                && patterns
                    .iter_mut()
                    .all(|p| rewrite_pattern_exprs(p, &mut |e| rewriter.rewrite_expr(e)))
                && rewrite_opt_expr(where_clause, &mut |e| rewriter.rewrite_expr(e))
        }
        Clause::Create { patterns, .. } => {
            !patterns.iter().any(|p| rewriter.pattern_binds_conflict(p))
                && patterns
                    .iter_mut()
                    .all(|p| rewrite_pattern_exprs(p, &mut |e| rewriter.rewrite_expr(e)))
        }
        Clause::Merge {
            pattern,
            on_create,
            on_match,
            ..
        } => {
            !rewriter.pattern_binds_conflict(pattern)
                && rewrite_pattern_exprs(pattern, &mut |e| rewriter.rewrite_expr(e))
                && on_create
                    .iter_mut()
                    .all(|item| rewrite_set_item_with(item, rewriter))
                && on_match
                    .iter_mut()
                    .all(|item| rewrite_set_item_with(item, rewriter))
        }
        Clause::Delete { expressions, .. } => {
            rewrite_expr_slice(expressions, &mut |e| rewriter.rewrite_expr(e))
        }
        Clause::Set { items, .. } => items
            .iter_mut()
            .all(|item| rewrite_set_item_with(item, rewriter)),
        Clause::Remove { items, .. } => items
            .iter_mut()
            .all(|item| rewrite_remove_item_with(item, rewriter)),
        Clause::Unwind { expression, alias } => {
            !rewriter.name_conflicts(alias) && rewriter.rewrite_expr(expression)
        }
        Clause::LoadCsv { url, variable, .. } => {
            !rewriter.name_conflicts(variable) && rewriter.rewrite_expr(url)
        }
        Clause::Finish => true,
        Clause::With { .. }
        | Clause::Return { .. }
        | Clause::Call { .. }
        | Clause::CallSubquery { .. }
        | Clause::Foreach { .. }
        | Clause::Conditional { .. }
        | Clause::Catalog(_)
        | Clause::CreateIndex { .. }
        | Clause::DropIndex { .. }
        | Clause::ShowIndexes
        | Clause::Use { .. } => false,
    }
}

/// Read-only counterpart of [`rewrite_non_projection_clause`].
pub(crate) fn visit_non_projection_clause(
    clause: &Clause,
    validator: &mut impl ClauseValidator,
) -> bool {
    match clause {
        Clause::Match {
            patterns,
            where_clause,
            search,
            ..
        } => {
            search.is_none()
                && !patterns.iter().any(|p| validator.pattern_binds_conflict(p))
                && patterns
                    .iter()
                    .all(|p| visit_pattern_exprs(p, &mut |e| validator.visit_expr(e)))
                && visit_opt_expr(where_clause, &mut |e| validator.visit_expr(e))
        }
        Clause::Create { patterns, .. } => {
            !patterns.iter().any(|p| validator.pattern_binds_conflict(p))
                && patterns
                    .iter()
                    .all(|p| visit_pattern_exprs(p, &mut |e| validator.visit_expr(e)))
        }
        Clause::Merge {
            pattern,
            on_create,
            on_match,
            ..
        } => {
            !validator.pattern_binds_conflict(pattern)
                && visit_pattern_exprs(pattern, &mut |e| validator.visit_expr(e))
                && on_create
                    .iter()
                    .all(|item| visit_set_item_with(item, validator))
                && on_match
                    .iter()
                    .all(|item| visit_set_item_with(item, validator))
        }
        Clause::Delete { expressions, .. } => expressions.iter().all(|e| validator.visit_expr(e)),
        Clause::Set { items, .. } => items
            .iter()
            .all(|item| visit_set_item_with(item, validator)),
        Clause::Remove { items, .. } => items
            .iter()
            .all(|item| visit_remove_item_with(item, validator)),
        Clause::Unwind { expression, alias } => {
            !validator.name_conflicts(alias) && validator.visit_expr(expression)
        }
        Clause::LoadCsv { url, variable, .. } => {
            !validator.name_conflicts(variable) && validator.visit_expr(url)
        }
        Clause::Finish => true,
        Clause::With { .. }
        | Clause::Return { .. }
        | Clause::Call { .. }
        | Clause::CallSubquery { .. }
        | Clause::Foreach { .. }
        | Clause::Conditional { .. }
        | Clause::Catalog(_)
        | Clause::CreateIndex { .. }
        | Clause::DropIndex { .. }
        | Clause::ShowIndexes
        | Clause::Use { .. } => false,
    }
}

pub(crate) fn rewrite_opt_expr(
    expr: &mut Option<Expr>,
    f: &mut impl FnMut(&mut Expr) -> bool,
) -> bool {
    match expr {
        None => true,
        Some(inner) => f(inner),
    }
}

pub(crate) fn visit_opt_expr(expr: &Option<Expr>, f: &mut impl FnMut(&Expr) -> bool) -> bool {
    match expr {
        None => true,
        Some(inner) => f(inner),
    }
}

pub(crate) fn rewrite_expr_slice(
    exprs: &mut [Expr],
    f: &mut impl FnMut(&mut Expr) -> bool,
) -> bool {
    exprs.iter_mut().all(f)
}

pub(crate) fn rewrite_label_expr(
    label_expr: &mut LabelExpr,
    f: &mut impl FnMut(&mut Expr) -> bool,
) -> bool {
    match label_expr {
        LabelExpr::Dynamic { expr, .. } => f(expr),
        LabelExpr::Not(inner) => rewrite_label_expr(inner, f),
        LabelExpr::And(items) | LabelExpr::Or(items) => {
            items.iter_mut().all(|item| rewrite_label_expr(item, f))
        }
        LabelExpr::Label(_) | LabelExpr::Wildcard => true,
    }
}

fn visit_label_expr(label_expr: &LabelExpr, f: &mut impl FnMut(&Expr) -> bool) -> bool {
    match label_expr {
        LabelExpr::Dynamic { expr, .. } => f(expr),
        LabelExpr::Not(inner) => visit_label_expr(inner, f),
        LabelExpr::And(items) | LabelExpr::Or(items) => {
            items.iter().all(|item| visit_label_expr(item, f))
        }
        LabelExpr::Label(_) | LabelExpr::Wildcard => true,
    }
}

pub(crate) fn rewrite_node_pattern(
    node: &mut NodePattern,
    f: &mut impl FnMut(&mut Expr) -> bool,
) -> bool {
    node.label_expr
        .as_mut()
        .is_none_or(|le| rewrite_label_expr(le, f))
        && rewrite_opt_expr(&mut node.properties, f)
        && rewrite_opt_expr(&mut node.where_clause, f)
}

fn visit_node_pattern(node: &NodePattern, f: &mut impl FnMut(&Expr) -> bool) -> bool {
    node.label_expr
        .as_ref()
        .is_none_or(|le| visit_label_expr(le, f))
        && visit_opt_expr(&node.properties, f)
        && visit_opt_expr(&node.where_clause, f)
}

pub(crate) fn rewrite_rel_pattern(
    rel: &mut RelPattern,
    f: &mut impl FnMut(&mut Expr) -> bool,
) -> bool {
    rel.type_expr
        .as_mut()
        .is_none_or(|te| rewrite_label_expr(te, f))
        && rewrite_opt_expr(&mut rel.properties, f)
        && rewrite_opt_expr(&mut rel.where_clause, f)
}

fn visit_rel_pattern(rel: &RelPattern, f: &mut impl FnMut(&Expr) -> bool) -> bool {
    rel.type_expr
        .as_ref()
        .is_none_or(|te| visit_label_expr(te, f))
        && visit_opt_expr(&rel.properties, f)
        && visit_opt_expr(&rel.where_clause, f)
}

pub(crate) fn rewrite_qpp(
    qpp: &mut QuantifiedPathPattern,
    f: &mut impl FnMut(&mut Expr) -> bool,
) -> bool {
    rewrite_elements(&mut qpp.elements, f) && rewrite_opt_expr(&mut qpp.where_clause, f)
}

fn visit_qpp(qpp: &QuantifiedPathPattern, f: &mut impl FnMut(&Expr) -> bool) -> bool {
    visit_elements(&qpp.elements, f) && visit_opt_expr(&qpp.where_clause, f)
}

pub(crate) fn rewrite_elements(
    elements: &mut [PatternElement],
    f: &mut impl FnMut(&mut Expr) -> bool,
) -> bool {
    elements.iter_mut().all(|element| match element {
        PatternElement::Node(node) => rewrite_node_pattern(node, f),
        PatternElement::Relationship(rel) => rewrite_rel_pattern(rel, f),
        PatternElement::Quantified(qpp) => rewrite_qpp(qpp, f),
    })
}

fn visit_elements(elements: &[PatternElement], f: &mut impl FnMut(&Expr) -> bool) -> bool {
    elements.iter().all(|element| match element {
        PatternElement::Node(node) => visit_node_pattern(node, f),
        PatternElement::Relationship(rel) => visit_rel_pattern(rel, f),
        PatternElement::Quantified(qpp) => visit_qpp(qpp, f),
    })
}

/// Rewrite every expression inside `pattern` (both compact `nodes`/`rels` and
/// `elements`, keeping them in sync when compact alternating) plus any
/// path-level `where_clause`.
pub(crate) fn rewrite_pattern_exprs(
    pattern: &mut PathPattern,
    f: &mut impl FnMut(&mut Expr) -> bool,
) -> bool {
    let compact = pattern.has_compact_alternating_elements();
    if !pattern
        .nodes
        .iter_mut()
        .all(|node| rewrite_node_pattern(node, f))
        || !pattern
            .rels
            .iter_mut()
            .all(|rel| rewrite_rel_pattern(rel, f))
    {
        return false;
    }
    if compact {
        pattern.rebuild_elements();
    } else if !rewrite_elements(&mut pattern.elements, f) {
        return false;
    }
    pattern.where_clause.as_deref_mut().is_none_or(f)
}

/// Read-only counterpart of [`rewrite_pattern_exprs`].
pub(crate) fn visit_pattern_exprs(
    pattern: &PathPattern,
    f: &mut impl FnMut(&Expr) -> bool,
) -> bool {
    let compact = pattern.has_compact_alternating_elements();
    if !pattern.nodes.iter().all(|node| visit_node_pattern(node, f))
        || !pattern.rels.iter().all(|rel| visit_rel_pattern(rel, f))
    {
        return false;
    }
    if !compact && !visit_elements(&pattern.elements, f) {
        return false;
    }
    pattern.where_clause.as_deref().is_none_or(f)
}

fn rewrite_set_item_with(item: &mut SetItem, rewriter: &mut impl ClauseRewriter) -> bool {
    match item {
        SetItem::Property { target, value }
        | SetItem::ReplaceAll { target, value }
        | SetItem::MergeMap { target, value }
        | SetItem::LabelsFunction { target, value, .. } => {
            rewriter.write_target_ok(target)
                && rewriter.rewrite_expr(target)
                && rewriter.rewrite_expr(value)
        }
        SetItem::Labels { target, labels } => {
            rewriter.write_target_ok(target)
                && rewriter.rewrite_expr(target)
                && labels
                    .iter_mut()
                    .all(|label| rewrite_label_expr(label, &mut |e| rewriter.rewrite_expr(e)))
        }
    }
}

fn visit_set_item_with(item: &SetItem, validator: &mut impl ClauseValidator) -> bool {
    match item {
        SetItem::Property { target, value }
        | SetItem::ReplaceAll { target, value }
        | SetItem::MergeMap { target, value }
        | SetItem::LabelsFunction { target, value, .. } => {
            validator.write_target_ok(target)
                && validator.visit_expr(target)
                && validator.visit_expr(value)
        }
        SetItem::Labels { target, labels } => {
            validator.write_target_ok(target)
                && validator.visit_expr(target)
                && labels
                    .iter()
                    .all(|label| visit_label_expr(label, &mut |e| validator.visit_expr(e)))
        }
    }
}

fn rewrite_remove_item_with(item: &mut RemoveItem, rewriter: &mut impl ClauseRewriter) -> bool {
    match item {
        RemoveItem::Property { target } => {
            rewriter.write_target_ok(target) && rewriter.rewrite_expr(target)
        }
        RemoveItem::Labels { target, labels } => {
            rewriter.write_target_ok(target)
                && rewriter.rewrite_expr(target)
                && labels
                    .iter_mut()
                    .all(|label| rewrite_label_expr(label, &mut |e| rewriter.rewrite_expr(e)))
        }
    }
}

fn visit_remove_item_with(item: &RemoveItem, validator: &mut impl ClauseValidator) -> bool {
    match item {
        RemoveItem::Property { target } => {
            validator.write_target_ok(target) && validator.visit_expr(target)
        }
        RemoveItem::Labels { target, labels } => {
            validator.write_target_ok(target)
                && validator.visit_expr(target)
                && labels
                    .iter()
                    .all(|label| visit_label_expr(label, &mut |e| validator.visit_expr(e)))
        }
    }
}
