//! The scope model of the expression walkers: which identifiers each
//! child of an identifier-binding variant sees ([`ChildScope`]), and the
//! two folds over that one table — the visiting form
//! ([`walk_scope_children`] / [`try_walk_scope_children`]) and the
//! rebuilding form ([`try_map_scope_children`]).

use std::ops::ControlFlow;

use relate_names::SmallName;

use crate::Expr;

/// The scope class of a child expression reported by
/// [`walk_scope_children`].
#[derive(Clone)]
pub enum ChildScope {
    /// Evaluated once per row, in the enclosing scope.
    Enclosing,
    /// A per-element body (a comprehension's predicate/projection, a
    /// quantifier's predicate, a reduce's expression/predicate) that
    /// evaluates once per element with these identifiers bound. The bound
    /// identifiers ride the IR's own name representation (ADR-0509 §1) —
    /// copies, never re-classified text.
    Element(Vec<SmallName>),
}

/// Whether `name` is an unbound read — the one test the free-variable
/// walkers' bare-variable and map-projection shorthand arms share (the
/// `bound` set is [`ChildScope::Element`]'s bound names, the identifiers
/// the traversal is inside), so the two arms cannot answer the same
/// question differently.
pub(super) fn reads(name: &SmallName, bound: &[SmallName]) -> bool {
    !bound.iter().any(|b| b == name)
}

/// The one enumeration of the scope model: for an identifier-binding
/// variant ([`Expr::binds_identifiers`]), every direct child in
/// [`Expr::each_child`] order with its [`ChildScope`] — the source/initial
/// children in the enclosing scope, the per-element bodies with the
/// identifiers the variant binds. `None` for every other variant, whose
/// children are all [`ChildScope::Enclosing`]. Both the visiting and the
/// rebuilding fold ride this table, so the arms below are the one place
/// that knows which child is the source and which are the bodies.
///
/// The `debug_assert!` in the fallback arm is the drift alarm: a variant
/// added to [`Expr::binds_identifiers`] without an arm here would otherwise
/// have its per-element bodies walked as per-row reads.
fn binding_scopes(expr: &Expr) -> Option<Vec<(&Expr, ChildScope)>> {
    Some(match expr {
        Expr::ListComp {
            ident,
            list,
            predicate,
            projection,
        } => {
            let bound = vec![ident.clone()];
            let mut slots = vec![(list.as_ref(), ChildScope::Enclosing)];
            if let Some(predicate) = predicate {
                slots.push((predicate.as_ref(), ChildScope::Element(bound.clone())));
            }
            slots.push((projection.as_ref(), ChildScope::Element(bound)));
            slots
        }
        Expr::MapComp {
            key_ident,
            value_ident,
            source,
            predicate,
            key_expr,
            value_expr,
        } => {
            let mut bound = Vec::new();
            if let Some(key_ident) = key_ident {
                bound.push(key_ident.clone());
            }
            bound.push(value_ident.clone());
            let mut slots = vec![(source.as_ref(), ChildScope::Enclosing)];
            if let Some(predicate) = predicate {
                slots.push((predicate.as_ref(), ChildScope::Element(bound.clone())));
            }
            slots.push((key_expr.as_ref(), ChildScope::Element(bound.clone())));
            slots.push((value_expr.as_ref(), ChildScope::Element(bound)));
            slots
        }
        Expr::Quantifier {
            ident,
            list,
            predicate,
            ..
        } => vec![
            (list.as_ref(), ChildScope::Enclosing),
            (predicate.as_ref(), ChildScope::Element(vec![ident.clone()])),
        ],
        Expr::Reduce {
            accumulator,
            initial,
            ident,
            list,
            expression,
        } => vec![
            (initial.as_ref(), ChildScope::Enclosing),
            (list.as_ref(), ChildScope::Enclosing),
            (
                expression.as_ref(),
                ChildScope::Element(vec![accumulator.clone(), ident.clone()]),
            ),
        ],
        Expr::AllReduce {
            accumulator,
            initial,
            ident,
            list,
            expression,
            predicate,
        } => {
            let bound = vec![accumulator.clone(), ident.clone()];
            vec![
                (initial.as_ref(), ChildScope::Enclosing),
                (list.as_ref(), ChildScope::Enclosing),
                (expression.as_ref(), ChildScope::Element(bound.clone())),
                (predicate.as_ref(), ChildScope::Element(bound)),
            ]
        }
        other => {
            debug_assert!(
                !other.binds_identifiers(),
                "identifier-binding variant missing a binding_scopes arm: {other:?}"
            );
            return None;
        }
    })
}

/// Visit `expr`'s children with their scope class.
///
/// [`Expr::children`] is the descent for every variant outside
/// [`Expr::binds_identifiers`]; [`binding_scopes`] is the one place that
/// knows, per identifier-binding variant, which child is the source
/// (evaluated once per row in the enclosing scope) and which are the
/// bodies evaluated once per element with the variant's identifiers bound.
/// Every scope-aware walker ([`expr_vars`](super::expr_vars),
/// [`references_any`](super::references_any), the planner's aggregation
/// leaf walks) classifies through this helper instead of re-listing the
/// binding variants.
pub fn walk_scope_children<'a>(expr: &'a Expr, f: &mut impl FnMut(&'a Expr, ChildScope)) {
    let _: ControlFlow<()> = try_walk_scope_children(expr, &mut |child, scope| {
        f(child, scope);
        ControlFlow::Continue(())
    });
}

/// [`walk_scope_children`]'s stoppable form: the first child whose visitor
/// breaks ends the walk — the one enumeration of the scope model, so a fold
/// that must stop early (a read-set predicate or a fallible walk) never
/// hand-rolls a flow accumulator around the unconditional walk.
/// [`walk_scope_children`] and [`try_for_each_scope_child`] both ride this.
pub(crate) fn try_walk_scope_children<'a, B>(
    expr: &'a Expr,
    f: &mut impl FnMut(&'a Expr, ChildScope) -> ControlFlow<B>,
) -> ControlFlow<B> {
    match binding_scopes(expr) {
        Some(slots) => {
            for (child, scope) in slots {
                f(child, scope)?;
            }
            ControlFlow::Continue(())
        }
        None => expr.each_child_until(&mut |child| f(child, ChildScope::Enclosing)),
    }
}

/// [`walk_scope_children`]'s fallible form (mirroring
/// [`try_map_scope_children`]): visits each direct child with its
/// [`ChildScope`] and stops immediately on the first `Err`.
pub fn try_for_each_scope_child<'a, E>(
    expr: &'a Expr,
    f: &mut impl FnMut(&'a Expr, ChildScope) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    super::control_to_result(try_walk_scope_children(expr, &mut |child, scope| {
        super::result_to_control(f(child, scope))
    }))
}

/// Rebuild `expr` with every direct child mapped through `f`, handing `f` each
/// child's [`ChildScope`] — the rebuild counterpart of [`walk_scope_children`]
/// and the scope-aware counterpart of [`Expr::map_children`].
///
/// For every identifier-binding variant ([`Expr::binds_identifiers`]), the
/// source/initial children receive [`ChildScope::Enclosing`] and the
/// per-element body children receive [`ChildScope::Element`] with that
/// variant's bound identifiers. All other variants delegate to
/// [`Expr::map_children`] with [`ChildScope::Enclosing`].
pub fn try_map_scope_children<E>(
    expr: &Expr,
    f: &mut impl FnMut(&Expr, ChildScope) -> std::result::Result<Expr, E>,
) -> std::result::Result<Expr, E> {
    match binding_scopes(expr) {
        None => expr.map_children(&mut |child| f(child, ChildScope::Enclosing)),
        Some(slots) => expr.map_children(&mut |child| {
            let (_, scope) = slots
                .iter()
                .find(|(slot, _)| std::ptr::eq(*slot, child))
                .expect("map_children visits exactly the children binding_scopes enumerates");
            f(child, scope.clone())
        }),
    }
}
