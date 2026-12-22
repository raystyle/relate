//! Shared expression walkers over the planner IR.
//!
//! Every expression walker is a fold over [`Expr::children`], so variant
//! coverage can no longer drift between the planner and the executor.
//! [`walk_scope_children`] (in [`scope`](self::scope)) is the one scope model: it reports each child
//! together with the identifiers its variant binds ([`ChildScope`]), and
//! the scope-aware folds ([`expr_vars`], [`references_any`], the planner's
//! aggregation leaf walks) ride it. The pattern/subquery variants carry
//! their own structure (`PathPattern` / `Query`), which `children()`
//! deliberately does not flatten; each fold states how it treats them.
//!
//! The clause-tree counterpart ([`crate::walk_query`]) descends into nested
//! queries (`CALL { … }`, `WHEN` branches, `FOREACH` bodies, `NEXT` stages
//! and the pattern/subquery variants `children()` skips) with exhaustive
//! matches, so a new clause or expression variant fails compilation there
//! instead of silently skipping a subtree.
//!
//! The name-collection folds live in [`vars`](self::vars); this module
//! keeps the `Expr` traversal core; the scope model lives in
//! [`scope`](self::scope).

use std::ops::ControlFlow;

use relate_names::SmallName;

use crate::{Expr, LabelExpr, MapProjectionItem};

mod qpp;
mod scope;
mod vars;

// The name-collection family's one path out of the private `vars`
// module: the crate re-export in `lib.rs` reads these names from here,
// so the public spelling (`relate_ir::expr_vars` &c.) never changed.
pub use qpp::{
    each_element_binding_name, each_group_binding_name, path_defers_qpp_predicates,
    qpp_predicate_split, qpp_predicates, QppPredicateSplit,
};
use scope::reads;
pub(crate) use scope::try_walk_scope_children;
pub use scope::{
    try_for_each_scope_child, try_map_scope_children, walk_scope_children, ChildScope,
};
pub use vars::{
    all_correlated_vars_satisfy, all_vars_satisfy, expr_row_vars, expr_vars, label_expr_vars,
    map_projection_shorthand_names, mentions_any_variable, path_pattern_mentions,
    path_pattern_vars, references_any, single_var_of, single_var_of_besides,
};
pub(crate) use vars::{
    collect_path_pattern_mentions, expr_var_names, expr_var_names_outside_bodies,
};

/// Run `enumerate`'s visit callback for every item until `step` answers
/// [`Break`](ControlFlow::Break) — the one spelling for the "invoke each
/// child until one answers" fold shared by [`Expr::each_child_until`] and
/// the clause-tree / pattern / label walks in [`crate::walk_query`].
pub(crate) fn until_break<T, B>(
    enumerate: impl FnOnce(&mut dyn FnMut(T)),
    mut step: impl FnMut(T) -> ControlFlow<B>,
) -> ControlFlow<B> {
    let mut flow = ControlFlow::Continue(());
    enumerate(&mut |item| {
        if flow.is_continue() {
            flow = step(item);
        }
    });
    flow
}

/// Reduce a fallible walk's [`ControlFlow<E>`] to [`Result<(), E>`] — the
/// one conversion shared by [`try_for_each_scope_child`],
/// [`crate::walk_query`]'s direct-slot sinks, and fallible
/// [`ClauseVisitor`](crate::ClauseVisitor) drivers.
pub fn control_to_result<E>(flow: ControlFlow<E>) -> std::result::Result<(), E> {
    match flow {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(err) => Err(err),
    }
}

/// Lift a [`Result<(), E>`] into a [`ControlFlow<E>`] for fallible
/// callbacks riding [`ControlFlow`]-based walks.
pub fn result_to_control<E>(res: std::result::Result<(), E>) -> ControlFlow<E> {
    match res {
        Ok(()) => ControlFlow::Continue(()),
        Err(err) => ControlFlow::Break(err),
    }
}

impl Expr {
    /// Direct child expressions, one canonical callback traversal.
    ///
    /// Uniform traversal used by every walker. Label expressions contribute
    /// the expressions inside their dynamic (`$(…)`) forms. Pattern-bearing
    /// variants (`PatternPred`, `ShortestPath`) and subquery
    /// variants (`ExistsSubquery`, `CountSubquery`, `CollectSubquery`)
    /// introduce their own scope and structure, so they report no children;
    /// walkers that need their internals (e.g. [`expr_vars`]) handle those
    /// variants explicitly.
    ///
    /// This is the one spelling of the child enumeration:
    /// [`children`](Expr::children) is its collecting form (it allocates a
    /// `Vec` per node — walkers on a hot path ride the callback instead),
    /// and the rebuilt-expression counterpart is
    /// [`map_children`](Expr::map_children).
    pub fn each_child<'a>(&'a self, visit: &mut impl FnMut(&'a Expr)) {
        match self {
            Expr::RuntimeValue(_)
            | Expr::Null
            | Expr::Bool(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::String(_)
            | Expr::Parameter(_)
            | Expr::Variable(_)
            | Expr::Star
            | Expr::CountStar
            | Expr::CaseOperand
            | Expr::DistanceMetric(_) => {}
            Expr::Property { expr, .. }
            | Expr::Unary { expr, .. }
            | Expr::IsType { expr, .. }
            | Expr::IsNormalized { expr, .. } => visit(expr.as_ref()),
            Expr::ChronoCompare { left, right, .. } => {
                visit(left.as_ref());
                visit(right.as_ref());
            }
            Expr::LabelPredicate {
                expr, label_expr, ..
            } => {
                visit(expr.as_ref());
                each_label_expr_child(label_expr, visit);
            }
            Expr::DynamicProperty { expr, key } => {
                visit(expr.as_ref());
                visit(key.as_ref());
            }
            Expr::Map(items) => {
                for (_, value) in items {
                    visit(value);
                }
            }
            Expr::List(items)
            | Expr::PathConstruct { elements: items }
            | Expr::Function { args: items, .. } => {
                for item in items {
                    visit(item);
                }
            }
            Expr::MapComp {
                source,
                predicate,
                key_expr,
                value_expr,
                ..
            } => {
                visit(source.as_ref());
                if let Some(p) = predicate {
                    visit(p.as_ref());
                }
                visit(key_expr.as_ref());
                visit(value_expr.as_ref());
            }
            Expr::Binary { left, right, .. } => {
                visit(left.as_ref());
                visit(right.as_ref());
            }
            Expr::Case {
                operand,
                when_then,
                else_expr,
            } => {
                if let Some(operand) = operand {
                    visit(operand);
                }
                for (when, then) in when_then {
                    visit(when);
                    visit(then);
                }
                if let Some(else_expr) = else_expr {
                    visit(else_expr);
                }
            }
            Expr::Subscript { expr, index } => {
                visit(expr.as_ref());
                visit(index.as_ref());
            }
            Expr::Slice { expr, start, end } => {
                visit(expr.as_ref());
                if let Some(start) = start {
                    visit(start);
                }
                if let Some(end) = end {
                    visit(end);
                }
            }
            Expr::ListComp {
                list,
                predicate,
                projection,
                ..
            } => {
                visit(list.as_ref());
                if let Some(predicate) = predicate {
                    visit(predicate);
                }
                visit(projection.as_ref());
            }
            Expr::Quantifier {
                list, predicate, ..
            } => {
                visit(list.as_ref());
                visit(predicate.as_ref());
            }
            Expr::Reduce {
                initial,
                list,
                expression,
                ..
            } => {
                visit(initial.as_ref());
                visit(list.as_ref());
                visit(expression.as_ref());
            }
            Expr::AllReduce {
                initial,
                list,
                expression,
                predicate,
                ..
            } => {
                visit(initial.as_ref());
                visit(list.as_ref());
                visit(expression.as_ref());
                visit(predicate.as_ref());
            }
            Expr::MapProjection { expr, items } => {
                visit(expr.as_ref());
                for item in items {
                    if let MapProjectionItem::KeyValue { value, .. } = item {
                        visit(value);
                    }
                }
            }
            Expr::PatternPred { .. }
            | Expr::ShortestPath { .. }
            | Expr::ExistsSubquery { .. }
            | Expr::CountSubquery { .. }
            | Expr::CollectSubquery { .. } => {}
        }
    }

    /// [`each_child`](Expr::each_child)'s collecting form: the same
    /// traversal rendered into a fresh `Vec`. Allocation-free walkers ride
    /// the callback directly; this form serves the callers that genuinely
    /// need an owned list (aggregating into another collection, indexing
    /// by position).
    pub fn children(&self) -> Vec<&Expr> {
        let mut out = Vec::new();
        self.each_child(&mut |child| out.push(child));
        out
    }

    /// [`each_child`](Expr::each_child)'s fallible form: the first child
    /// whose visitor errors stops the walk, matching a `?`-loop over
    /// `children()`'s order — children after the first error are not
    /// visited (the first error is the answer either way, and a caller
    /// accumulating per-child diagnostics must not rely on the rest).
    pub fn try_each_child<'a, E>(
        &'a self,
        visit: &mut impl FnMut(&'a Expr) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let mut err = Ok(());
        self.each_child(&mut |child| {
            if err.is_ok() {
                err = visit(child);
            }
        });
        err
    }

    /// [`each_child`](Expr::each_child)'s early-exit form: the first child
    /// whose visitor breaks stops the walk, and the remaining children are
    /// not visited. The one carrier of the stop flow for the scope folds, so
    /// none re-spells a `ControlFlow` -> `Result` -> `ControlFlow` round trip.
    pub(crate) fn each_child_until<'a, B>(
        &'a self,
        visit: &mut impl FnMut(&'a Expr) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        until_break(|emit| self.each_child(&mut |child| emit(child)), visit)
    }

    /// Rebuild the expression with every direct child (the same set
    /// [`children`](Expr::children) reports) replaced by `f`'s result.
    /// Scope-bearing variants (`PatternPred`, `ShortestPath`,
    /// the subquery forms) carry their own structure and
    /// are returned unchanged, exactly matching `children()`'s skip set —
    /// the exhaustive match here is the rebuild counterpart of that walk,
    /// so a walker recurses over every traversable subtree instead of a
    /// hand-listed few variants.
    pub fn map_children<E>(
        &self,
        f: &mut impl FnMut(&Expr) -> std::result::Result<Expr, E>,
    ) -> std::result::Result<Expr, E> {
        Ok(match self {
            Expr::RuntimeValue(_)
            | Expr::Null
            | Expr::Bool(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::String(_)
            | Expr::Parameter(_)
            | Expr::Variable(_)
            | Expr::Star
            | Expr::CountStar
            | Expr::CaseOperand
            | Expr::DistanceMetric(_) => self.clone(),
            Expr::Property { expr, key, key_id } => Expr::Property {
                key_id: *key_id,
                expr: Box::new(f(expr)?),
                key: key.clone(),
            },
            Expr::DynamicProperty { expr, key } => Expr::DynamicProperty {
                expr: Box::new(f(expr)?),
                key: Box::new(f(key)?),
            },
            Expr::LabelPredicate {
                expr,
                label_expr,
                strict,
            } => Expr::LabelPredicate {
                expr: Box::new(f(expr)?),
                label_expr: map_label_expr_children(label_expr, f)?,
                strict: *strict,
            },
            Expr::Map(items) => Expr::Map(
                items
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), f(value)?)))
                    .collect::<std::result::Result<_, E>>()?,
            ),
            Expr::List(items) => Expr::List(map_expr_children(items, f)?),
            Expr::PathConstruct { elements } => Expr::PathConstruct {
                elements: map_expr_children(elements, f)?,
            },
            Expr::Unary { op, expr } => Expr::Unary {
                op: *op,
                expr: Box::new(f(expr)?),
            },
            Expr::Binary { op, left, right } => Expr::Binary {
                op: *op,
                left: Box::new(f(left)?),
                right: Box::new(f(right)?),
            },
            Expr::Function {
                name,
                distinct,
                args,
            } => Expr::Function {
                name: name.clone(),
                distinct: *distinct,
                args: map_expr_children(args, f)?,
            },
            Expr::Case {
                operand,
                when_then,
                else_expr,
            } => Expr::Case {
                operand: map_opt_child(operand.as_deref(), f)?,
                when_then: when_then
                    .iter()
                    .map(|(when, then)| Ok((f(when)?, f(then)?)))
                    .collect::<std::result::Result<_, E>>()?,
                else_expr: map_opt_child(else_expr.as_deref(), f)?,
            },
            Expr::Subscript { expr, index } => Expr::Subscript {
                expr: Box::new(f(expr)?),
                index: Box::new(f(index)?),
            },
            Expr::Slice { expr, start, end } => Expr::Slice {
                expr: Box::new(f(expr)?),
                start: map_opt_child(start.as_deref(), f)?,
                end: map_opt_child(end.as_deref(), f)?,
            },
            Expr::ListComp {
                ident,
                list,
                predicate,
                projection,
            } => Expr::ListComp {
                ident: ident.clone(),
                list: Box::new(f(list)?),
                predicate: map_opt_child(predicate.as_deref(), f)?,
                projection: Box::new(f(projection)?),
            },
            Expr::MapComp {
                key_ident,
                value_ident,
                source,
                predicate,
                key_expr,
                value_expr,
            } => Expr::MapComp {
                key_ident: key_ident.clone(),
                value_ident: value_ident.clone(),
                source: Box::new(f(source)?),
                predicate: map_opt_child(predicate.as_deref(), f)?,
                key_expr: Box::new(f(key_expr)?),
                value_expr: Box::new(f(value_expr)?),
            },
            Expr::Quantifier {
                kind,
                ident,
                list,
                predicate,
            } => Expr::Quantifier {
                kind: *kind,
                ident: ident.clone(),
                list: Box::new(f(list)?),
                predicate: Box::new(f(predicate)?),
            },
            Expr::Reduce {
                accumulator,
                initial,
                ident,
                list,
                expression,
            } => Expr::Reduce {
                accumulator: accumulator.clone(),
                initial: Box::new(f(initial)?),
                ident: ident.clone(),
                list: Box::new(f(list)?),
                expression: Box::new(f(expression)?),
            },
            Expr::AllReduce {
                accumulator,
                initial,
                ident,
                list,
                expression,
                predicate,
            } => Expr::AllReduce {
                accumulator: accumulator.clone(),
                initial: Box::new(f(initial)?),
                ident: ident.clone(),
                list: Box::new(f(list)?),
                expression: Box::new(f(expression)?),
                predicate: Box::new(f(predicate)?),
            },
            Expr::IsType {
                expr,
                type_expr,
                negated,
            } => Expr::IsType {
                expr: Box::new(f(expr)?),
                type_expr: type_expr.clone(),
                negated: *negated,
            },
            Expr::IsNormalized {
                expr,
                form,
                negated,
            } => Expr::IsNormalized {
                expr: Box::new(f(expr)?),
                form: form.clone(),
                negated: *negated,
            },
            Expr::ChronoCompare {
                left,
                op,
                right,
                negated,
            } => Expr::ChronoCompare {
                left: Box::new(f(left)?),
                op: *op,
                right: Box::new(f(right)?),
                negated: *negated,
            },
            Expr::MapProjection { expr, items } => Expr::MapProjection {
                expr: Box::new(f(expr)?),
                items: items
                    .iter()
                    .map(|item| match item {
                        MapProjectionItem::KeyValue { key, value } => {
                            Ok(MapProjectionItem::KeyValue {
                                key: key.clone(),
                                value: f(value)?,
                            })
                        }
                        other => Ok(other.clone()),
                    })
                    .collect::<std::result::Result<_, E>>()?,
            },
            // Scope-bearing variants: `children()` deliberately reports no
            // children for these, so the rebuild keeps them intact.
            Expr::PatternPred { .. }
            | Expr::ShortestPath { .. }
            | Expr::ExistsSubquery { .. }
            | Expr::CountSubquery { .. }
            | Expr::CollectSubquery { .. } => self.clone(),
        })
    }

    /// Whether the variant introduces its own scope/structure that
    /// [`children`](Expr::children) deliberately does not flatten: pattern
    /// predicates, `shortestPath`, and the
    /// `EXISTS`/`COUNT`/`COLLECT` subquery forms. The answer is the one
    /// payload classification ([`bearing`](Expr::bearing)), so walkers
    /// that must refuse or specially handle these variants consult this
    /// predicate — or the payload itself — instead of re-listing the
    /// variants. The
    /// `scope_bearing_variants_read_the_graph_and_match_children_skip_set`
    /// test keeps it aligned with `children()`'s skip set and with
    /// [`reads_graph`](Self::reads_graph)'s reads answer.
    pub fn is_scope_bearing(&self) -> bool {
        self.bearing().is_some()
    }

    /// Whether evaluating the expression reads the graph: a pattern
    /// predicate, an expression `shortestPath`, an
    /// `EXISTS`/`COUNT`/`COLLECT` subquery — a pattern comprehension
    /// included, lowering to `COLLECT` on the way here. The published
    /// name of the reads answer, so consumers asking "does this read
    /// the graph?" call this predicate instead of the scope fact; the
    /// answer is today exactly the scope-bearing classification
    /// ([`is_scope_bearing`](Self::is_scope_bearing) — the payload set
    /// [`bearing`](Expr::bearing) unifies, the one home of the variant
    /// list), so this predicate delegates rather than re-listing the
    /// variants: it is the one place a future scope-bearing variant
    /// that does *not* read the graph diverges. The
    /// `scope_bearing_variants_read_the_graph_and_match_children_skip_set`
    /// test pins today's agreement.
    pub fn reads_graph(&self) -> bool {
        self.is_scope_bearing()
    }

    /// Whether the variant binds its own identifiers (a comprehension's or
    /// quantifier's iteration variable, a map comprehension's key/value
    /// idents, a reduce's accumulator and iteration variable). Their bodies
    /// evaluate once per element rather than once per row, so an aggregate
    /// has no group to fold there. The one vocabulary for that class:
    /// walkers that must treat the bodies specially (grouping-key leaves,
    /// nested aggregates) consult this predicate instead of re-listing the
    /// variants. The `every_identifier_binding_variant_opens_an_element_scope`
    /// and `walk_scope_children_classifies_every_binding_variant` tests (in
    /// `walk/tests.rs`) keep this predicate and [`walk_scope_children`]'s
    /// arms aligned — a new binding variant must grow both.
    pub fn binds_identifiers(&self) -> bool {
        matches!(
            self,
            Expr::ListComp { .. }
                | Expr::MapComp { .. }
                | Expr::Quantifier { .. }
                | Expr::Reduce { .. }
                | Expr::AllReduce { .. }
        )
    }

    /// Whether this expression is syntax a form row reads in place (a typed
    /// distance-metric keyword), never a value to bind or evaluate alone.
    pub fn is_syntax_argument(&self) -> bool {
        matches!(self, Expr::DistanceMetric(_))
    }

    /// Pre-order traversal: `f` sees `self`, then every descendant.
    pub fn visit(&self, f: &mut impl FnMut(&Expr)) {
        f(self);
        self.each_child(&mut |child| child.visit(&mut *f));
    }

    /// Whether `pred` holds for this expression or any descendant expression.
    pub fn any(&self, pred: &mut impl FnMut(&Expr) -> bool) -> bool {
        if pred(self) {
            return true;
        }
        let mut hit = false;
        self.each_child(&mut |child| {
            if !hit && child.any(&mut *pred) {
                hit = true;
            }
        });
        hit
    }

    /// Whether `pred` holds for this expression or any descendant in
    /// the crate's one deep pre-order descent (`walk_query`'s
    /// `walk_expr`), which reaches the pattern- and subquery-bearing
    /// variants [`each_child`](Expr::each_child) skips because they
    /// carry their own structure (`COUNT { RETURN a.p + 1 }` holds the
    /// read of `a`). [`any`](Expr::any)'s deep twin, short-circuit and
    /// all — the descent's [`ControlFlow`] seam stops the whole walk at
    /// the first expression that answers — and the predicate form every
    /// deep reader rides ([`contains_deep`](Expr::contains_deep) is its
    /// equality specialization), so a probe over the descent never
    /// re-spells its scaffolding. Crate-internal: the public shape is
    /// its consumer (`contains_deep`).
    pub(crate) fn any_deep(&self, pred: &mut impl FnMut(&Expr) -> bool) -> bool {
        // The clause-walker adapter lives with its siblings in
        // `walk_query` (the module that already imports this one);
        // this module keeps the probe's published shape only.
        crate::walk_query::expr_any_deep(self, pred)
    }

    /// Whether `self` contains `needle` as itself or as a subexpression
    /// — [`any_deep`](Expr::any_deep)'s equality specialization, over
    /// the same deep descent and its scope model. No private second
    /// descent: the reach and its scope model live in the walker every
    /// deep reader rides.
    pub fn contains_deep(&self, needle: &Expr) -> bool {
        self.any_deep(&mut |expr| expr == needle)
    }
}

/// Rebuild a child-expression list with `f`.
/// Remap one optional child, boxing the result (the `Option` counterpart
/// of the `Box::new(f(child)?)` arms in [`Expr::map_children`]).
fn map_opt_child<E>(
    child: Option<&Expr>,
    f: &mut impl FnMut(&Expr) -> std::result::Result<Expr, E>,
) -> std::result::Result<Option<Box<Expr>>, E> {
    child.map(|c| f(c).map(Box::new)).transpose()
}

fn map_expr_children<E>(
    items: &[Expr],
    f: &mut impl FnMut(&Expr) -> std::result::Result<Expr, E>,
) -> std::result::Result<Vec<Expr>, E> {
    items.iter().map(f).collect()
}

fn map_label_expr_children<E>(
    label_expr: &LabelExpr,
    f: &mut impl FnMut(&Expr) -> std::result::Result<Expr, E>,
) -> std::result::Result<LabelExpr, E> {
    Ok(match label_expr {
        LabelExpr::Dynamic { expr, quantifier } => LabelExpr::Dynamic {
            expr: Box::new(f(expr)?),
            quantifier: *quantifier,
        },
        LabelExpr::Not(inner) => LabelExpr::Not(Box::new(map_label_expr_children(inner, f)?)),
        LabelExpr::And(items) => LabelExpr::And(
            items
                .iter()
                .map(|item| map_label_expr_children(item, f))
                .collect::<std::result::Result<_, E>>()?,
        ),
        LabelExpr::Or(items) => LabelExpr::Or(
            items
                .iter()
                .map(|item| map_label_expr_children(item, f))
                .collect::<std::result::Result<_, E>>()?,
        ),
        LabelExpr::Label(_) | LabelExpr::Wildcard => label_expr.clone(),
    })
}

/// The variable an expression is rooted in, descending only through the
/// access chain — a bare variable, a property access (`n.k`), a dynamic
/// property (`n[k]`) and a subscript (`n[x][y]`) — or `None` for any other
/// shape (a literal, a function call, a `CASE`). The one walk of the
/// target-shape fact the write-target class decision reads (REL8-1813):
/// a variable-rooted SET/REMOVE target is the runtime type-error shape,
/// every other target the pinned compile-time one.
pub fn root_variable(expr: &Expr) -> Option<&SmallName> {
    match expr {
        Expr::Variable(name) => Some(name),
        Expr::Property { expr, .. }
        | Expr::DynamicProperty { expr, .. }
        | Expr::Subscript { expr, .. } => root_variable(expr),
        _ => None,
    }
}

/// The one enumeration of a label expression's dynamic (`$(…)`) child
/// expressions — the `LabelExpr` counterpart of
/// [`Expr::each_child`](Expr::each_child)'s canonical callback traversal.
pub(crate) fn each_label_expr_child<'a>(
    label_expr: &'a LabelExpr,
    visit: &mut impl FnMut(&'a Expr),
) {
    match label_expr {
        LabelExpr::Dynamic { expr, .. } => visit(expr),
        LabelExpr::Not(inner) => each_label_expr_child(inner, visit),
        LabelExpr::And(items) | LabelExpr::Or(items) => {
            for item in items {
                each_label_expr_child(item, visit);
            }
        }
        LabelExpr::Label(_) | LabelExpr::Wildcard => {}
    }
}

#[cfg(test)]
mod tests;
