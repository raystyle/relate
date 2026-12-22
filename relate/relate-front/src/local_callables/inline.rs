//! Inline expansion of an expression-bodied local function into its call
//! site's expression (REL8-2977).
//!
//! `DEFINE FUNCTION f(x) = <expr>` called as `f(a)` needs no subquery: the
//! body is a value expression over its own parameters, so the call becomes
//! the body with each parameter replaced by its argument. An eligible body
//! is a *binder-free* expression whose only variables are the function's
//! parameters (no comprehension, quantifier, `reduce`, pattern, subquery,
//! aggregate or map projection). With nothing in the body that can bind or
//! capture a name, the replacement is capture-free by construction, so no
//! scope engine is needed. Every other body keeps the subquery rewrite
//! (`rewrite.rs`) unchanged.
//!
//! Call-by-value is kept (each argument evaluates once per call, in
//! argument order):
//!
//! ```text
//! f(a)                  a trivial: a variable, literal, `$param` or a
//!   => <body[x := a]>   property chain over one -- pure and cheap, so
//!                       duplicating it into several uses is unobservable
//!
//! f(g(a))               any other argument is bound once through a
//!   => head([_lc1 IN [g(a)] | <body[x := _lc1]>])      fresh-named
//!                       one-element comprehension; the fresh name cannot
//!                       collide with anything the argument references
//! ```
//!
//! Neither shape runs a nested statement pass, so neither consumes the
//! nested-evaluation budget (ADR-0395).
//!
//! Two entry points: [`as_expression_body`] normalises a definition's body when
//! it is registered, turning a braced `{ RETURN <expr> LIMIT 1 }` function
//! body into the expression body `= <expr>` (ADR-0924), and `expand_call`
//! expands a call of an eligible function at its call site: the resolved
//! body, or the written body resolved there (ADR-0925).

use relate_names::SmallName;
use relate_parser::{
    Expr, ExprEdge, ExprEdgeMut, ExprKind, FunctionCallExpr, ListComprehensionExpr, LiteralValue,
    LocalCallableKind, LocalDefinitionBody, LocalParam,
};

use relate_core::Result;

use crate::ident_hash::IdentHashSet;

use super::Resolver;
use crate::ast::boolean_slot::is_boolean_operator;

/// Whether `body` can be expanded into a call site: every node is an
/// allow-listed pure scalar form, every variable is a parameter, and
/// there is no pattern, subquery, aggregate or dynamic label. The allow-list
/// (not a deny-list) is deliberate: a later `Expr` variant is ineligible
/// until someone decides otherwise, and an ineligible body keeps the
/// subquery rewrite, so a miss costs speed, never meaning. A parameter
/// that declares a type is likewise ineligible: the inline expansion has
/// no scope clause to carry the typed import through, so the call keeps
/// the subquery rewrite whose import binding enforces the declared type
/// per row.
pub(super) fn inlinable(body: &Expr, params: &[LocalParam]) -> bool {
    // Eligibility, use counting and substitution scan the parameter list per
    // variable node: a huge parameter list keeps the subquery rewrite.
    params.len() <= MAX_INLINE_PARAMS
        && params.iter().all(|param| param.type_expr.is_none())
        && inlinable_body(body, params)
}

/// Whether every edge of `expr` is an expression edge satisfying `child` or a
/// dynamic-free label edge (rejecting dynamic labels, patterns and subqueries).
fn edges_satisfy(expr: &Expr, child: &mut impl FnMut(&Expr) -> bool) -> bool {
    expr.try_for_each_edge(|edge| match edge {
        ExprEdge::Expr(c) if child(c) => Ok(()),
        ExprEdge::Label(label) if !label.contains_dynamic() => Ok(()),
        ExprEdge::Expr(_) | ExprEdge::Label(_) | ExprEdge::Pattern(_) | ExprEdge::Subquery(_) => {
            Err(())
        }
    })
    .is_ok()
}

fn inlinable_body(body: &Expr, params: &[LocalParam]) -> bool {
    let node_ok = match &body.kind {
        ExprKind::Variable(name) => params.iter().any(|param| param.name == *name),
        ExprKind::FunctionCall(call) => {
            // `DISTINCT` on a non-aggregate keeps the rewrite, which raises its
            // authored error for it.
            !call.distinct && !call.name.with_str(crate::agg::is_aggregate_name)
        }
        ExprKind::Literal(_)
        | ExprKind::Parameter(_)
        | ExprKind::List(_)
        | ExprKind::Map(_)
        | ExprKind::StringInterp(_)
        | ExprKind::Property(_)
        | ExprKind::Binary(_)
        | ExprKind::Unary(_)
        | ExprKind::Comparison(_)
        | ExprKind::In(_)
        | ExprKind::IsNull(_)
        | ExprKind::IsType(_)
        | ExprKind::IsNormalized(_)
        | ExprKind::ChronologicalCompare(_)
        | ExprKind::StringMatch(_)
        | ExprKind::Case(_)
        | ExprKind::Subscript(_)
        | ExprKind::HasLabel(_)
        | ExprKind::Paren(_) => true,
        // Binders, patterns, subqueries, aggregation markers, map
        // projections (whose bare-variable items read the scope by name),
        // and every form not listed above.
        _ => false,
    };
    node_ok && edges_satisfy(body, &mut |child| inlinable_body(child, params))
}

/// The most parameters an inlined function may declare.
const MAX_INLINE_PARAMS: usize = 64;

/// The most bound arguments one inlined call may carry; each is one
/// `head([…])` nesting level in the expansion, so the cap bounds its depth.
const MAX_BOUND_ARGS: usize = 16;

/// The longest string literal substituted into several uses.
const MAX_SUBSTITUTED_STRING: usize = 64;

/// An argument whose evaluation can raise an error (a property read off a
/// non-map, a parameter nobody supplied). Substituting it moves or drops
/// that evaluation, so it is only substituted where the body evaluates it
/// unconditionally.
fn is_fallible(arg: &Expr) -> bool {
    match &arg.kind {
        ExprKind::Parameter(_) | ExprKind::Property(_) => true,
        ExprKind::Paren(inner) => is_fallible(inner),
        _ => false,
    }
}

/// Whether the body can skip or reorder the evaluation of a subexpression:
/// a `CASE` arm, a boolean operator (`AND`/`OR` skip an operand; `XOR` and
/// `NOT` ride the one operator table, conservatively), or `coalesce`.
fn evaluates_conditionally(body: &Expr) -> bool {
    let here = match &body.kind {
        ExprKind::Case(_) => true,
        ExprKind::Binary(b) => is_boolean_operator(b.op),
        ExprKind::FunctionCall(call) => call.name.with_str(|n| n.eq_ignore_ascii_case("coalesce")),
        _ => false,
    };
    here || !edges_satisfy(body, &mut |child| !evaluates_conditionally(child))
}

/// Calls `visit` on `expr` and every expression below it, pre-order. The one
/// walk the counting and collecting folds below ride (expression edges
/// only; patterns, subqueries and labels carry no `Expr` of an eligible
/// body or closed argument).
fn for_each_node(expr: &Expr, visit: &mut impl FnMut(&Expr)) {
    visit(expr);
    let Ok(()) = expr.try_for_each_edge::<std::convert::Infallible>(|edge| {
        if let ExprEdge::Expr(child) = edge {
            for_each_node(child, visit);
        }
        Ok(())
    });
}

/// How many times `body` reads the variable `name`.
fn uses_of(body: &Expr, name: &SmallName) -> u32 {
    let mut count = 0u32;
    for_each_node(body, &mut |node| {
        count += u32::from(matches!(&node.kind, ExprKind::Variable(v) if v == name));
    });
    count
}

/// Every variable `expr` reads. Deliberately not the scope-aware
/// `ast::collect` helper: that one skips children a binder introduces,
/// and a binder-avoiding name must avoid every spelling.
fn collect_variables(expr: &Expr, out: &mut IdentHashSet<SmallName>) {
    for_each_node(expr, &mut |node| {
        if let ExprKind::Variable(name) = &node.kind {
            out.insert(name.clone());
        }
    });
}

/// The node count of `expr`: what one substituted copy of it adds to the
/// expansion budget (the same one-per-expression-node unit `body_weight`
/// charges for an expression body).
pub(super) fn node_count(expr: &Expr) -> u32 {
    let mut count = 0u32;
    for_each_node(expr, &mut |_| count = count.saturating_add(1));
    count
}

/// Whether an argument is a closed expression: no pattern, subquery, map
/// projection or dynamic label anywhere, so every variable it reads is a visible
/// `ExprKind::Variable`.
fn is_closed(arg: &Expr) -> bool {
    // A map projection's bare item (`m{x}`) reads the scope by name and is
    // no `Expr` edge, so a binder could capture it: the argument keeps the
    // subquery rewrite (the same exclusion `inlinable` makes for a body).
    !matches!(&arg.kind, ExprKind::MapProjection(_)) && edges_satisfy(arg, &mut is_closed)
}

/// An argument whose duplication into several uses is unobservable: pure
/// (a variable, literal, `$param`, or a property read off one) and cheap.
/// Anything else is evaluated once and bound.
fn is_trivial(arg: &Expr) -> bool {
    match &arg.kind {
        // A long string literal is cloned per use, so it is bound once
        // instead: the clone stays bounded by the body's charged node
        // weight times a constant.
        ExprKind::Literal(LiteralValue::String(text)) => text.len() <= MAX_SUBSTITUTED_STRING,
        ExprKind::Variable(_) | ExprKind::Literal(_) | ExprKind::Parameter(_) => true,
        ExprKind::Paren(inner) => is_trivial(inner),
        ExprKind::Property(access) => {
            access.static_property().is_some() && is_trivial(&access.expr)
        }
        _ => false,
    }
}

/// Replaces every parameter variable in `expr` by its mapped expression in
/// one pass. The replacement is not itself revisited, so a swap
/// (`f(b, a)` for parameters `(a, b)`) stays simultaneous. Eligible bodies
/// have only expression edges; the structural edges cannot occur.
fn substitute(expr: &mut Expr, map: &[(SmallName, Expr)]) {
    if let ExprKind::Variable(name) = &expr.kind {
        if let Some((_, replacement)) = map.iter().find(|(param, _)| param == name) {
            *expr = replacement.clone();
        }
        return;
    }
    let Ok(()) = expr.try_for_each_edge_mut::<std::convert::Infallible>(|edge| {
        if let ExprEdgeMut::Expr(child) = edge {
            substitute(child, map);
        }
        Ok(())
    });
}

/// The body a function is registered with: a braced `{ RETURN <expr> [AS a]
/// LIMIT 1 }` body becomes the expression body `= <expr>` and takes the
/// inline path (ADR-0924); every other body, and every procedure, is
/// returned unchanged.
///
/// The shape that qualifies is `validate::plain_single_row`'s, its one home.
/// Such a body emits exactly one row holding `<expr>`; the alias is not
/// visible outside the body, so it is dropped.
pub(super) fn as_expression_body(
    kind: LocalCallableKind,
    body: LocalDefinitionBody,
) -> LocalDefinitionBody {
    if let (LocalCallableKind::Function, LocalDefinitionBody::Query(query)) = (kind, &body) {
        if let Some(expr) = super::validate::plain_single_row(query) {
            return LocalDefinitionBody::Expression(expr.clone());
        }
    }
    body
}

/// A call's parameters paired with the arguments bound to them, so the
/// two lists cannot be read out of step.
type ParamArgs<'a> = [(&'a LocalParam, &'a Expr)];

/// How one argument enters the expansion.
#[derive(Clone, Copy)]
enum Binding {
    /// Substituted into the body's `uses` reads of its parameter.
    Substitute { uses: u32 },
    /// Evaluated once under a fresh name.
    Bind,
}

/// What a call of a function becomes.
pub(super) enum Expanded {
    /// An expression standing where the call was written.
    Expression(Expr),
    /// The call stays a subquery; the completed arguments, for its rewrite.
    Subquery(Vec<Expr>),
}

/// Whether every argument can ride the expansion: closed (no pattern,
/// subquery, map projection or dynamic label) and aggregate-free. An
/// aggregate argument stays inside the subquery of the rewrite: bound by a
/// comprehension it would become an aggregate item of the enclosing
/// projection and regroup it.
fn arguments_expand(args: &[Expr]) -> bool {
    args.iter().all(is_closed) && !args.iter().any(crate::agg::contains_aggregation_anywhere)
}

/// How each argument enters `body`.
///
/// Decided last argument first: a substituted argument is evaluated inside
/// the body, after every bound one, so a fallible argument with a bound
/// argument after it is bound too, keeping the failure that call order
/// would observe first. An unused parameter still evaluates its argument
/// once (an undefined variable or a failing read is an error today), so it
/// is bound, not dropped.
fn substitution_plan(pairs: &ParamArgs<'_>, body: &Expr) -> Vec<Binding> {
    let conditional = evaluates_conditionally(body);
    let mut plan = vec![Binding::Bind; pairs.len()];
    let mut later_bound = false;
    for (i, (param, arg)) in pairs.iter().enumerate().rev() {
        let uses = uses_of(body, &param.name);
        let substitute =
            uses > 0 && is_trivial(arg) && !(is_fallible(arg) && (conditional || later_bound));
        if substitute {
            plan[i] = Binding::Substitute { uses };
        }
        later_bound |= !substitute;
    }
    plan
}

/// Whether the plan binds no more arguments than [`MAX_BOUND_ARGS`]: each
/// bound argument is one comprehension nesting level of the expansion.
fn within_bound_cap(plan: &[Binding]) -> bool {
    plan.iter().filter(|b| matches!(b, Binding::Bind)).count() <= MAX_BOUND_ARGS
}

/// `body` with every parameter replaced: a substituted argument by its
/// expression (each copy charged to the expansion budget), a bound one by a
/// fresh variable, returned beside its argument for [`wrap_bindings`].
fn bind_arguments(
    resolver: &mut Resolver,
    pairs: &ParamArgs<'_>,
    body: &Expr,
    plan: &[Binding],
) -> Result<(Expr, Vec<(SmallName, Expr)>)> {
    let mut mentioned = IdentHashSet::default();
    for (_, arg) in pairs {
        collect_variables(arg, &mut mentioned);
    }
    let mut map: Vec<(SmallName, Expr)> = Vec::with_capacity(pairs.len());
    let mut bound: Vec<(SmallName, Expr)> = Vec::new();
    for (&(param, arg), binding) in pairs.iter().zip(plan) {
        match *binding {
            Binding::Substitute { uses } => {
                resolver.charge_weight(uses.saturating_mul(node_count(arg)))?;
                map.push((param.name.clone(), arg.clone()));
            }
            Binding::Bind => {
                let temp = resolver.next_internal_name_avoiding(&mentioned);
                map.push((
                    param.name.clone(),
                    Expr::unspanned(ExprKind::Variable(temp.clone())),
                ));
                bound.push((temp, arg.clone()));
            }
        }
    }
    let mut expanded = body.clone();
    substitute(&mut expanded, &map);
    Ok((expanded, bound))
}

/// `expanded` under the argument bindings, nested in argument order so
/// evaluation order matches the call: `head([_lcN IN [<arg>] | …])`.
fn wrap_bindings(bound: Vec<(SmallName, Expr)>, mut expanded: Expr) -> Expr {
    for (temp, arg) in bound.into_iter().rev() {
        expanded = Expr::unspanned(ExprKind::FunctionCall(FunctionCallExpr {
            name: "head".into(),
            args: vec![Expr::unspanned(ExprKind::ListComprehension(Box::new(
                ListComprehensionExpr {
                    variable: temp,
                    list_expr: Expr::unspanned(ExprKind::List(vec![arg])),
                    where_expr: None,
                    map_expr: Some(expanded),
                },
            )))],
            distinct: false,
        }));
    }
    expanded
}

impl Resolver {
    /// What a call of `callable` becomes: its body expanded into the call
    /// site when its [`CallableBody`] says so, else the call stays a
    /// subquery. Arguments are completed (arity, defaults, the static type
    /// check) once, first; a call that stays a subquery hands the completed
    /// arguments to its rewrite.
    pub(super) fn expand_call(
        &mut self,
        callable: &super::Callable,
        args: Vec<Expr>,
    ) -> Result<Expanded> {
        let args = super::rewrite::complete_args(&callable.name, &callable.params, args)?;
        Ok(match self.expand_completed(callable, &args)? {
            Some(expanded) => Expanded::Expression(expanded),
            None => Expanded::Subquery(args),
        })
    }

    /// The expansion of one call with its completed argument list: the
    /// arguments bound or substituted per the body's plan, a written body
    /// resolved over the fresh names against the definitions visible where
    /// it was defined, and the bindings wrapped around the result. The
    /// arguments never pass through the resolver again (they were resolved
    /// at the call), and a written body's own subquery calls read only the
    /// fresh names, so nothing a caller wrote is captured. `None` leaves the
    /// call to the subquery rewrite: a subquery body, an argument that is not
    /// expandable ([`arguments_expand`]: a pattern, subquery, map
    /// projection, dynamic label or aggregate), or more bound arguments than
    /// [`MAX_BOUND_ARGS`] (each is one nesting level).
    fn expand_completed(
        &mut self,
        callable: &super::Callable,
        args: &[Expr],
    ) -> Result<Option<Expr>> {
        if callable.params.len() != args.len() {
            return Err(relate_core::Error::internal(
                "a local function call reached its expansion with an incomplete argument list",
            ));
        }
        let pairs: Vec<_> = callable.params.iter().zip(args).collect();
        let (body, plan, visible) = match &callable.body {
            super::CallableBody::Inline(body) => (body, substitution_plan(&pairs, body), None),
            super::CallableBody::Authored { written, .. } => (
                &written.expr,
                vec![Binding::Bind; pairs.len()],
                Some(written.visible.as_slice()),
            ),
            super::CallableBody::Subquery(_) => return Ok(None),
        };
        if !arguments_expand(args) || !within_bound_cap(&plan) {
            return Ok(None);
        }
        let (mut expanded, bindings) = bind_arguments(self, &pairs, body, &plan)?;
        if let Some(visible) = visible {
            self.resolve_within(visible, &mut expanded)?;
        }
        Ok(Some(wrap_bindings(bindings, expanded)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(count: usize) -> Vec<LocalParam> {
        (0..count)
            .map(|i| LocalParam {
                name: SmallName::from_name(&format!("p{i}")),
                type_expr: None,
                default: None,
            })
            .collect()
    }

    #[test]
    fn a_procedure_body_is_never_an_expression_body() {
        // Only a function's braced `RETURN … LIMIT 1` is the expression
        // `= <expr>`; the same body of a procedure keeps its rows.
        let stmt = relate_parser::parse(
            "DEFINE PROCEDURE p(x) :: (a) { RETURN x AS a LIMIT 1 } CALL p(1) YIELD a RETURN a",
        )
        .expect("parses");
        let definition = &stmt.definitions[0];
        assert!(matches!(
            as_expression_body(definition.kind, definition.body.clone()),
            LocalDefinitionBody::Query(_)
        ));
    }

    #[test]
    fn the_parameter_cap_is_the_only_gate_between_64_and_65_parameters() {
        // The body is one parameter read, so eligibility rests on the
        // parameter count alone.
        let body = Expr::unspanned(ExprKind::Variable(SmallName::from_name("p0")));
        assert!(inlinable(&body, &params(MAX_INLINE_PARAMS)));
        assert!(!inlinable(&body, &params(MAX_INLINE_PARAMS + 1)));
    }
}
