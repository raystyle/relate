//! The recursive aggregate-expression evaluator: aggregate calls read their
//! group's resolved accumulators, every non-aggregate leaf reads the seed row, and the transparent
//! combinators (map, list, comprehension, CASE, binary, …) recurse through
//! the same scope.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};

use relate_core::{Error, Result, Value};
use relate_ir::{walk_scope_children, BinaryOp, ChildScope, Expr};
use relate_names::{FunctionName, SmallName};

use crate::eval::{
    eval, eval_case_with, eval_connective, eval_function_with, expr_vars, row_independent_leaf,
    with_absorbing_fold,
};
use crate::overlay::ExecGraph;
use crate::row::Row;

/// One group's resolved aggregate calls, read back by the evaluator.
pub(crate) struct FoldedGroup<'e> {
    values: Vec<(&'e Expr, Result<Value>)>,
}

impl<'e> FoldedGroup<'e> {
    pub(super) fn new(values: Vec<(&'e Expr, Result<Value>)>) -> Self {
        Self { values }
    }

    /// The value of the call at `expr` (by identity).
    fn value(&self, expr: &Expr) -> Result<Value> {
        self.values
            .iter()
            .find(|(site, _)| std::ptr::eq(*site, expr))
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| {
                Err(Error::internal(
                    "an aggregate call was not discovered before the group resolved",
                ))
            })
    }
}

/// The scope one aggregation evaluation reads, travelling through the
/// recursion: where an aggregate call's value comes from. A folded group
/// supplies the resolved accumulators plus the `seed` row a non-aggregate
/// leaf is asked about; the discovery pass that finds the call sites the
/// accumulators are built for supplies nowhere (the call is recorded and
/// reads as null, and there is no seed row).
#[derive(Clone, Copy)]
pub(crate) enum AggScope<'a, 'e> {
    Folded {
        folded: &'a FoldedGroup<'e>,
        seed: Option<&'a Row>,
        /// The once-evaluated simple-CASE operand while that CASE's arm
        /// predicates evaluate; `Expr::CaseOperand` reads it. Carried
        /// beside the seed, never merged into it, so an empty group's
        /// missing seed stays missing for every other leaf.
        case_operand: Option<&'a Value>,
    },
    Discover(&'a RefCell<Vec<&'e Expr>>),
}

impl<'a, 'e> AggScope<'a, 'e> {
    /// A projection item's scope: aggregate calls read the group's resolved
    /// values, non-aggregate leaves ask about `seed` — the group's first
    /// row, or (ADR-0453) an importing subquery's scope row for the phantom
    /// keyless group, whose imports are per-row constants present even
    /// when the body's rows are gone; `None` for an empty group elsewhere.
    /// An `ORDER BY` key's or HAVING's scope is the same with the projected
    /// output row as `seed`: aggregate calls still read the group, every
    /// non-aggregate leaf asks about the row whose names the projection's
    /// aliases shadow.
    pub(crate) fn of_group(folded: &'a FoldedGroup<'e>, seed: Option<&'a Row>) -> Self {
        Self::Folded {
            folded,
            seed,
            case_operand: None,
        }
    }

    /// The discovery pass: aggregate calls are recorded into `found`.
    pub(super) fn discovering(found: &'a RefCell<Vec<&'e Expr>>) -> Self {
        Self::Discover(found)
    }

    /// This scope with `value` as the CASE operand the arm predicates'
    /// [`Expr::CaseOperand`] leaves read; the group's accumulators and seed
    /// are unchanged. A `None` value (an expression outside the simple
    /// CASE's arm predicates) keeps the scope's operand. Only a folded
    /// scope evaluates arms (the discovery pass walks the CASE as a
    /// compound), so a discovery scope is returned as it is.
    fn with_case_operand<'b>(&self, value: Option<&'b Value>) -> AggScope<'b, 'e>
    where
        'a: 'b,
    {
        match self {
            Self::Folded {
                folded,
                seed,
                case_operand,
            } => AggScope::Folded {
                folded,
                seed: *seed,
                case_operand: value.or(*case_operand),
            },
            Self::Discover(found) => AggScope::Discover(found),
        }
    }

    /// The value of the [`Expr::CaseOperand`] leaf: the enclosing CASE's
    /// operand while its arm predicates evaluate, `null` in the discovery
    /// pass (the call sites are being recorded, no value is read), and an
    /// internal error for a placeholder reached outside its CASE.
    fn case_operand(&self) -> Result<Value> {
        match self {
            Self::Folded {
                case_operand: Some(value),
                ..
            } => Ok((*value).clone()),
            Self::Folded { .. } => Err(Error::internal(
                "a CASE operand reference was evaluated outside its CASE",
            )),
            Self::Discover(_) => Ok(Value::Null),
        }
    }

    /// The row a non-aggregate leaf is asked about; the discovery pass has
    /// none.
    fn seed(&self) -> Option<&'a Row> {
        match self {
            Self::Folded { seed, .. } => *seed,
            Self::Discover(_) => None,
        }
    }

    /// The value of the aggregate call at `call`, or its recording.
    fn aggregate_call(&self, call: &'e Expr) -> Result<Value> {
        match self {
            Self::Folded { folded, .. } => folded.value(call),
            Self::Discover(found) => {
                found.borrow_mut().push(call);
                Ok(Value::Null)
            }
        }
    }

    /// Whether this is the discovery pass, whose combinators stop after
    /// their children are walked.
    fn is_discovery(&self) -> bool {
        matches!(self, Self::Discover(_))
    }
}

/// The base of this evaluation's synthetic child names.
const SYNTHETIC_CHILD_PREFIX: &str = "__agg_c";

/// The prefix of this evaluation's synthetic child names:
/// [`SYNTHETIC_CHILD_PREFIX`], lengthened until no seed column and no
/// variable `expr` reads starts with it, so a synthetic binding can never
/// shadow a user variable (a user may spell a name in the internal `__`
/// namespace).
fn fresh_prefix(graph: &ExecGraph<'_>, seed: Option<&Row>, expr: &Expr) -> String {
    let mut read = HashSet::new();
    expr_vars(expr, &mut read);
    let seed_columns = seed
        .into_iter()
        .flat_map(|row| row.keys().map(String::as_str));
    graph.uncolliding_prefix(
        SYNTHETIC_CHILD_PREFIX,
        read.iter().map(String::as_str).chain(seed_columns),
    )
}

/// Bind `child` under its synthetic `name` and return the `Expr::Variable`
/// that reads it back — one pass over both sides, so the name stream the
/// combinator inserts and the names its rebuilt expression references
/// cannot drift apart.
///
/// A syntax argument ([`Expr::is_syntax_argument`]) is read in place by its
/// form row, never bound or evaluated alone.
fn bind_child<'e>(children: &mut Vec<(String, &'e Expr)>, name: String, child: &'e Expr) -> Expr {
    if child.is_syntax_argument() {
        return child.clone();
    }
    children.push((name.clone(), child));
    // The synthetic combinator name enters the IR's name domain here,
    // classified once at construction.
    Expr::Variable(SmallName::from_name(&name))
}

/// Bind every enclosing-scope child of `expr` under a synthetic
/// `{prefix}{i}` name (collected into `children`) and rebuild `expr` so
/// those positions read the synthetic variables — the one bind-and-rebuild
/// every compound agg arm rides. The IR's scope model
/// ([`walk_scope_children`]) is the whole classification: a
/// comprehension's source (and a `reduce`'s initial and list) is
/// enclosing — it folds the group here, bound under its synthetic name —
/// while the per-element bodies (a comprehension's predicate and
/// projection, a quantifier's predicate, a `reduce`'s expression and
/// predicate) stay the original subtrees, evaluated inside the rebuilt
/// form's own scope; every other variant's children are all enclosing.
/// The canonical rebuild ([`Expr::map_children`]) walks the same children
/// in the same order, so the name stream and the rebuild positions cannot
/// drift — the cursor's exhaustion is the invariant that pins it.
///
/// Each enclosing child is recursively `agg_eval`'d under its synthetic
/// name and the rebuilt expression runs as scalar `eval` over a row seeded
/// from the scope's seed row (a harmless superset of whatever the child
/// leaves read). The single-wrapper positions (unary, property, IS TYPE,
/// IS NORMALIZED, the chrono comparisons, subscripts, slices, map
/// projections, non-aggregate calls) bind every child; the front leaves
/// them open, this is the executor's classification. List and map
/// literals ride the same walk, so scalar `eval`'s per-allocation charge
/// holds on this second evaluation path. CASE keeps its own folded-pass
/// arm — its arms must select before they evaluate — while its discovery
/// rides this shared walk (ADR-0198 ruling 2).
fn bind_enclosing_children<'e>(
    expr: &'e Expr,
    prefix: &str,
    children: &mut Vec<(String, &'e Expr)>,
) -> Expr {
    let mut replacements: Vec<Expr> = Vec::new();
    walk_scope_children(expr, &mut |child, scope| match scope {
        ChildScope::Enclosing => replacements.push(bind_child(
            children,
            format!("{prefix}{}", replacements.len()),
            child,
        )),
        ChildScope::Element(_) => replacements.push(child.clone()),
    });
    let mut replacements = replacements.into_iter();
    expr.map_children::<std::convert::Infallible>(&mut |_| {
        Ok(replacements
            .next()
            .expect("map_children rebuilds exactly the children walk_scope_children visited"))
    })
    .expect("the rebuild is infallible when every child position is filled")
}

/// Evaluate `expr` in `scope`. An aggregate call reads the value its
/// group's accumulator resolved to (the group's rows were streamed through
/// the accumulators, never retained); every non-aggregate leaf evaluates
/// against the seed row. No seed means an empty group: there is no row to
/// ask, so a non-aggregate leaf is null.
pub(crate) fn agg_eval<'e>(
    graph: &ExecGraph<'_>,
    scope: AggScope<'_, 'e>,
    expr: &'e Expr,
    params: &BTreeMap<String, Value>,
) -> Result<Value> {
    match expr {
        Expr::CountStar => scope.aggregate_call(expr),
        Expr::CaseOperand => scope.case_operand(),
        Expr::Function { name, args, .. } => {
            agg_eval_function(graph, scope, expr, name, args, params)
        }
        Expr::Case {
            operand,
            when_then,
            else_expr,
        } => agg_eval_case(
            graph,
            scope,
            expr,
            operand.as_deref(),
            when_then,
            else_expr,
            params,
        ),
        Expr::Binary { op, left, right } => {
            agg_eval_binary(graph, scope, expr, *op, left, right, params)
        }
        // Every compound arm rides the one bind-and-rebuild (see
        // `bind_enclosing_children`, which owns the rationale).
        Expr::List(_)
        | Expr::Map(_)
        | Expr::ListComp { .. }
        | Expr::MapComp { .. }
        | Expr::Quantifier { .. }
        | Expr::Reduce { .. }
        | Expr::AllReduce { .. }
        | Expr::Unary { .. }
        | Expr::Property { .. }
        | Expr::DynamicProperty { .. }
        | Expr::LabelPredicate { .. }
        | Expr::IsType { .. }
        | Expr::IsNormalized { .. }
        | Expr::ChronoCompare { .. }
        | Expr::Subscript { .. }
        | Expr::Slice { .. }
        | Expr::MapProjection { .. }
        | Expr::PathConstruct { .. } => agg_eval_compound(graph, scope, expr, params),
        // Exhaustive leaf arm: row-independent leaves resolve without a seed,
        // so an empty group keeps the literal's result (ADR-0503); every other
        // leaf asks the seed row, and there is none for an empty group. No
        // `_ =>` wildcard so a new `Expr` variant forces explicit placement.
        Expr::RuntimeValue(_)
        | Expr::Null
        | Expr::Bool(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::String(_)
        | Expr::Parameter(_)
        | Expr::Variable(_)
        | Expr::Star
        | Expr::DistanceMetric(_)
        | Expr::PatternPred { .. }
        | Expr::ShortestPath { .. }
        | Expr::ExistsSubquery { .. }
        | Expr::CountSubquery { .. }
        | Expr::CollectSubquery { .. } => match row_independent_leaf(expr, params) {
            Some(leaf) => leaf,
            None => match scope.seed() {
                Some(row) => eval(graph, row, expr, params),
                None => Ok(Value::Null),
            },
        },
    }
}

/// A CASE in an aggregate projection. ADR-0198 ruling 2: an aggregate call
/// in any CASE arm belongs to this enclosing projection, so the discovery
/// pass walks every WHEN condition, THEN result and ELSE — which arm a group
/// takes is not knowable before it folds. Discovery therefore rides the one
/// bind-and-rebuild ([`agg_eval_compound`], the canonical walk every
/// compound takes) rather than a second listing of CASE's child layout; the
/// folded pass then reads the one shared CASE policy ([`eval_case_with`])
/// with this evaluator, so a CASE over an aggregate selects as lazily as the
/// row-scalar form: an unselected arm's scalar expression — an erroring
/// division, say — never evaluates, while the aggregate call it carries was
/// still folded with the group. The once-evaluated simple-CASE operand
/// rides the scope, read by the arm predicates' `CaseOperand` leaves.
fn agg_eval_case<'e>(
    graph: &ExecGraph<'_>,
    scope: AggScope<'_, 'e>,
    expr: &'e Expr,
    operand: Option<&'e Expr>,
    when_then: &'e [(Expr, Expr)],
    else_expr: &'e Option<Box<Expr>>,
    params: &BTreeMap<String, Value>,
) -> Result<Value> {
    eval_or_discover(graph, scope, expr, params, || {
        eval_case_with(operand, when_then, else_expr, |expr, bound| {
            agg_eval(graph, scope.with_case_operand(bound), expr, params)
        })
    })
}

/// A call in an aggregate projection. The canonical aggregate
/// classification lives in `relate-ir` (single definition, re-exported by
/// `relate-front::agg`; lowering has already canonicalized alias
/// spellings): an aggregate call reads its group's folded value. Any other
/// call is transparent — discovery walks every argument through the
/// bind-and-rebuild, so each nested aggregate call is folded; outside
/// discovery the scalar dispatch runs with this evaluator, so `coalesce`
/// stops at its first non-null argument here as it does in `eval`. A form
/// row takes syntax, not values, and keeps the bind-and-rebuild.
fn agg_eval_function<'e>(
    graph: &ExecGraph<'_>,
    scope: AggScope<'_, 'e>,
    expr: &'e Expr,
    name: &FunctionName,
    args: &'e [Expr],
    params: &BTreeMap<String, Value>,
) -> Result<Value> {
    if relate_ir::is_agg_call(expr) {
        return scope.aggregate_call(expr);
    }
    eval_or_discover(graph, scope, expr, params, || {
        eval_function_with(
            graph,
            name,
            args,
            |arg| agg_eval(graph, scope, arg, params),
            || agg_eval_compound(graph, scope, expr, params),
        )
    })
}

/// A binary operator in an aggregate projection, through `eval`'s one
/// absorbing-constant fold (`count(*) OR true` never evaluates
/// `count(*)`): a folded node walks neither operand, so discovery records
/// no aggregate call in the discarded one. Every other node is walked by
/// discovery and, outside it, ends `AND`/`OR` on a decided left operand
/// (ADR-0761) — each operand read once, so a nested chain stays linear.
fn agg_eval_binary<'e>(
    graph: &ExecGraph<'_>,
    scope: AggScope<'_, 'e>,
    expr: &'e Expr,
    op: BinaryOp,
    left: &'e Expr,
    right: &'e Expr,
    params: &BTreeMap<String, Value>,
) -> Result<Value> {
    with_absorbing_fold(
        op,
        left,
        right,
        |folded| {
            Ok(if scope.is_discovery() {
                Value::Null
            } else {
                Value::Bool(folded)
            })
        },
        || {
            eval_or_discover(graph, scope, expr, params, || {
                eval_connective(graph, op, left, right, |operand| {
                    agg_eval(graph, scope, operand, params)
                })
            })
        },
    )
}

/// The discovery split every transparent combinator shares: discovery walks
/// `expr` through the bind-and-rebuild ([`agg_eval_compound`]) so every
/// nested aggregate call is recorded, and the folded pass answers through
/// `folded`, which reads the group's values.
fn eval_or_discover<'e>(
    graph: &ExecGraph<'_>,
    scope: AggScope<'_, 'e>,
    expr: &'e Expr,
    params: &BTreeMap<String, Value>,
    folded: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    if scope.is_discovery() {
        return agg_eval_compound(graph, scope, expr, params);
    }
    folded()
}

/// The one compound bind-and-rebuild tail: bind every enclosing child of
/// `expr` under its synthetic name, then delegate the rebuild — which
/// references those names via `Expr::Variable` — to scalar `eval` over
/// the seeded row (see [`agg_eval_combinator`]).
fn agg_eval_compound<'e>(
    graph: &ExecGraph<'_>,
    scope: AggScope<'_, 'e>,
    expr: &'e Expr,
    params: &BTreeMap<String, Value>,
) -> Result<Value> {
    let mut children = Vec::new();
    let prefix = fresh_prefix(graph, scope.seed(), expr);
    let rebuilt = bind_enclosing_children(expr, &prefix, &mut children);
    agg_eval_combinator(graph, scope, &children, params, rebuilt)
}

/// Shared shape of the transparent-combinator arms: recursively `agg_eval`
/// each child, bind the results under their synthetic `__agg_*` names in a
/// row seeded from the scope's seed row (cloned, or default when there is
/// none), and delegate the `rebuilt` combinator — which references those
/// names via `Expr::Variable` — to scalar `eval`.
fn agg_eval_combinator<'e>(
    graph: &ExecGraph<'_>,
    scope: AggScope<'_, 'e>,
    children: &[(String, &'e Expr)],
    params: &BTreeMap<String, Value>,
    rebuilt: Expr,
) -> Result<Value> {
    let mut row = scope.seed().cloned().unwrap_or_default();
    for (name, child) in children {
        row.insert(name.as_str().into(), agg_eval(graph, scope, child, params)?);
    }
    if scope.is_discovery() {
        // The children are walked and recorded; the wrapper runs over the
        // folded values only once a group has them.
        return Ok(Value::Null);
    }
    eval(graph, &row, &rebuilt, params)
}

#[cfg(test)]
mod tests {
    use relate_core::Value;

    use crate::exec::test_support::exec_cypher;
    use crate::graph::Graph;

    /// A grouping key spelled in the internal `__agg_c` namespace is the
    /// user's variable: the synthetic child bindings must not shadow it
    /// inside a per-element body.
    #[test]
    fn a_user_variable_in_the_synthetic_namespace_is_not_shadowed() {
        let g = Graph::default();
        let base = super::SYNTHETIC_CHILD_PREFIX;
        for name in [
            format!("{base}0"),
            base.to_string(),
            format!("{base}_0"),
            format!("{base}___0"),
        ] {
            let result = exec_cypher(
                &g,
                &format!(
                    "WITH 7 AS {name} RETURN {name}, \
                     [x IN [1] | x + {name}] + [count(*)] AS r"
                ),
            );
            assert_eq!(
                result.rows[0][1],
                Value::List(vec![Value::Int(8), Value::Int(1)].into()),
                "variable {name}"
            );
        }
    }
}
