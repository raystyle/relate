//! The scalar function dispatcher (`function()`), the BUILTINS
//! name-to-implementation table, and the helpers shared by the per-cluster
//! builtin modules under `function/`.

use std::collections::BTreeMap;
use std::sync::Arc;

use relate_core::{point_to_string_text, Error, Result, Value};
use relate_ir::Expr;
use relate_model::value::java_double_text;
use relate_names::FunctionName;

use crate::overlay::ExecGraph;
use crate::row::Row;

use super::eval;

mod bar;
mod convert;
pub(super) mod entity;
mod implementation;
mod list;
mod load_csv;
pub(crate) use list::{RangePlan, RangeValues};
mod math;
mod property;
mod registry;
mod scalar;
mod spatial;
mod string;
mod temporal;
mod vector;

use implementation::{BuiltinImplementation, Form};
use registry::{arity_rejection, lookup_builtin, BuiltinRow};
pub(crate) use registry::{is_row_unstable_node, reads_entity_state, unwrap_case_fold_expr};

/// `substring(vals[0], vals[1], vals[2])` through the builtin itself: the
/// borrowed string reads call it only for a value that is not a string, so
/// the type error (or null) stays the builtin's one answer.
pub(crate) fn substring_call(graph: &ExecGraph<'_>, vals: Vec<Value>) -> Result<Value> {
    string::bi_substring(graph, "substring", vals)
}

/// The one resolution of a call against the builtin table, shared by both
/// call spellings — the scalar [`function`] dispatcher and the UNWIND
/// [`lazy_range`] — so lazy_range's resolves-exactly-as promise holds by
/// construction, never by mirroring the steps. `n` is the call's
/// lower-cased name (each caller derives it once); the row's arity
/// contract is enforced here, before any argument is evaluated.
fn resolve_call(n: &str, args: &[Expr]) -> Result<Option<&'static BuiltinRow>> {
    let Some(builtin) = lookup_builtin(n) else {
        return Ok(None);
    };
    // The one cross-layer arity table's bounds win over the row's own
    // (REL8-3114: rows for the shared names historically carried a wider
    // `ARITY_AT_LEAST_ONE` where the contract is exact — masked by the
    // planner's earlier check; the shared detail matches the impls' own
    // one-argument fallback, so no observable text moves). The row's
    // contract stays the fallback for names the shared table does not
    // carry.
    if let Some(contract) = relate_core::builtin_arity(n) {
        if let Some(detail) = contract.violation(args.len()) {
            return Err(Error::invalid_number_of_arguments(detail));
        }
    }
    if let Some(requirement) = builtin.arity.violation(args.len()) {
        return Err(Error::syntax(arity_rejection(n, requirement, args.len())));
    }
    Ok(Some(builtin))
}

/// Evaluate each argument in order with `eval_arg`, answering the first
/// non-null value without evaluating the rest; null when every argument is
/// null — the `coalesce` row's policy.
fn first_non_null<'e>(
    args: &'e [Expr],
    mut eval_arg: impl FnMut(&'e Expr) -> Result<Value>,
) -> Result<Value> {
    for arg in args {
        let value = eval_arg(arg)?;
        if !value.is_null() {
            return Ok(value);
        }
    }
    Ok(Value::Null)
}

/// The compile-time half of [`function`]'s resolution for one call: a call
/// outside its builtin row's arity contract is the error the evaluated
/// call reports, decided before any argument exists. A name without a
/// builtin row (an aggregate, a `graph.*` selector) has no row contract
/// here — whether a name exists is the planner's binder's question.
pub(crate) fn check_call_arity(name: &str, args: &[Expr]) -> Result<()> {
    resolve_call(&lowercase_name(name), args).map(|_| ())
}

/// The lower-cased call name, borrowed when it already is lower case (the
/// common spelling), so a call allocates no `String` per evaluation.
fn lowercase_name(name: &str) -> std::borrow::Cow<'_, str> {
    if name.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(name.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(name)
    }
}

/// The `range(...)` call an `UNWIND` can walk without building its list:
/// resolves the call exactly as [`function`] does — through the one
/// [`resolve_call`] both spellings read, then the arguments in order —
/// and returns the plan instead of the materialized list. `None` for
/// every other call.
pub(crate) fn lazy_range(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    name: &str,
    args: &[Expr],
) -> Result<Option<RangePlan>> {
    let n = lowercase_name(name);
    let n: &str = &n;
    let Some(builtin) = resolve_call(n, args)? else {
        return Ok(None);
    };
    // The resolved row's registered name is the registry's own canonical
    // spelling; the lazy-source vocabulary itself lives in relate-ir
    // (`is_lazy_generator`), the one row the planner's hoist gate reads
    // too (REL8-3263) — a new lazy source names itself there.
    if !relate_ir::is_lazy_generator_name(builtin.name) {
        return Ok(None);
    }
    let vals = eval_args(graph, row, params, args)?;
    list::range_plan(&vals).map(Some)
}

pub(crate) fn function(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    name: &FunctionName,
    _distinct: bool,
    args: &[Expr],
) -> Result<Value> {
    dispatch(
        graph,
        name,
        args,
        |arg| eval(graph, row, arg, params),
        |form| form(graph, row, params, args),
    )
}

/// [`function`] with the caller's argument evaluator — the call twin of
/// [`super::eval_connective`] and [`super::eval_case_with`], for an
/// evaluator that reads operands its own way (the aggregate projection's
/// folded values). The call resolves once; every value-taking row's
/// arguments, and the `coalesce` row's lazily, go through `eval_arg`. A
/// form row takes syntax rather than values, so the caller answers it
/// through `on_form`.
pub(crate) fn eval_function_with<'e>(
    graph: &ExecGraph<'_>,
    name: &FunctionName,
    args: &'e [Expr],
    eval_arg: impl FnMut(&'e Expr) -> Result<Value>,
    on_form: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    dispatch(graph, name, args, eval_arg, |_| on_form())
}

/// The one call dispatch behind [`function`] and [`eval_function_with`].
fn dispatch<'e>(
    graph: &ExecGraph<'_>,
    name: &FunctionName,
    args: &'e [Expr],
    eval_arg: impl FnMut(&'e Expr) -> Result<Value>,
    on_form: impl FnOnce(Form) -> Result<Value>,
) -> Result<Value> {
    // One authored-name → lowercase-text read per call; the table matches
    // text (REL8-3114: `&FunctionName` threads here, no new per-row work).
    name.with_str(|text| dispatch_text(graph, text, args, eval_arg, on_form))
}

/// The one call dispatch behind [`function`] and [`eval_function_with`],
/// on the lowercase name text the tables match.
fn dispatch_text<'e>(
    graph: &ExecGraph<'_>,
    name: &str,
    args: &'e [Expr],
    eval_arg: impl FnMut(&'e Expr) -> Result<Value>,
    on_form: impl FnOnce(Form) -> Result<Value>,
) -> Result<Value> {
    let n = lowercase_name(name);
    let n: &str = &n;
    // Resolve the row and validate the call's shape before evaluating any
    // argument: a malformed call reports its arity (LABS-667, Neo4j 42I13:
    // "does not provide the required number of arguments"), never an
    // argument's own error, and the evaluator does no work for it. The row
    // owns the contract, so registering a builtin is the one decision
    // point.
    let Some(builtin) = resolve_call(n, args)? else {
        if relate_front::agg::is_aggregate_name(n) {
            // 42I24: an aggregate call outside an aggregation context is a
            // compile-time `SyntaxError` in Neo4j, not a semantic error — the
            // front end rejects the contexts it owns, and this scalar-eval
            // backstop keeps the same class for the aggregation-transparent
            // positions it does not (LABS-744).
            return Err(Error::invalid_aggregation(format!(
                "{n}() is an aggregating function"
            )));
        }
        // 42N48 "no such function" is a SyntaxError-class error in Neo4j,
        // not a semantic one; the kind token carries the class.
        return Err(Error::unknown_function(n));
    };
    match builtin.implementation {
        // The form rows receive the *unevaluated* arguments: their
        // trailing argument is syntax (a property-name identifier, a
        // distance-metric literal), never a value, so no argument is
        // evaluated before the form's own lowering.
        BuiltinImplementation::Form(form) => on_form(form),
        // `coalesce` evaluates only up to its first non-null argument.
        BuiltinImplementation::FirstNonNull => first_non_null(args, eval_arg),
        // Every value-taking shape: the arguments are evaluated exactly
        // once, in order, at this one site, before any implementation
        // runs.
        BuiltinImplementation::Applied(applied) => {
            applied.call(graph, n, eval_arguments(args, eval_arg)?)
        }
    }
}

/// Evaluate every argument in order with `eval_arg`, stopping at the first
/// error — the one prelude of every value-taking implementation shape.
fn eval_arguments<'e, F>(args: &'e [Expr], eval_arg: F) -> Result<Vec<Value>>
where
    F: FnMut(&'e Expr) -> Result<Value>,
{
    args.iter().map(eval_arg).collect()
}

/// [`eval_arguments`] with the scalar evaluator over `row`, for the callers
/// that evaluate a call's arguments outside [`dispatch`]: the range plan
/// and the shortest-path `length` form's non-path fallback.
fn eval_args(
    graph: &ExecGraph<'_>,
    row: &Row,
    params: &BTreeMap<String, Value>,
    args: &[Expr],
) -> Result<Vec<Value>> {
    eval_arguments(args, |arg| eval(graph, row, arg, params))
}

/// How a value reads as text under the Cypher string-rendering policy of
/// `toString()` and string interpolation (ADR-0759, ADR-0936): the one
/// classification [`classify_value_text`] returns, so each caller matches
/// every outcome by name.
pub(crate) enum ValueText {
    /// An accepted scalar and its text. A STRING is the same shared
    /// payload (no copy).
    Scalar(Arc<str>),
    /// A container or graph value — LIST, MAP, NODE, RELATIONSHIP, PATH —
    /// which each caller routes on its own (`toString()` renders the
    /// display form, interpolation rejects it).
    Container,
    Null,
    Bytes,
}

/// The one exhaustive match over `Value` for string rendering (no `_`: a
/// new variant fails compilation here). A STRING passes through shared; a
/// FLOAT, and a POINT's coordinates, take Java's `Double.toString` form;
/// every other accepted scalar — a VECTOR included, whose display form is
/// its one rendering — renders through [`Value::to_display_string`]
/// (temporals at full precision, ADR-0448).
pub(crate) fn classify_value_text(v: &Value) -> ValueText {
    match v {
        Value::String(s) => ValueText::Scalar(Arc::clone(s)),
        Value::Float(f) => ValueText::Scalar(java_double_text(*f).into()),
        Value::Point(p) => ValueText::Scalar(point_to_string_text(p).into()),
        Value::Bool(_)
        | Value::Int(_)
        | Value::Temporal(_)
        | Value::Uuid(_)
        | Value::Vector { .. } => ValueText::Scalar(v.to_display_string().into()),
        Value::List(_)
        | Value::Map(_)
        | Value::Node(_)
        | Value::Relationship(_)
        | Value::Path(_) => ValueText::Container,
        Value::Null => ValueText::Null,
        Value::Bytes(_) => ValueText::Bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::convert::{bi_tostring, bi_tostringornull};
    use super::registry::{
        builtins, is_nondeterministic, Arity, ARITY_ANY_LOWERED_INTERP, ARITY_AT_LEAST_ONE,
        ARITY_AT_MOST_ONE, ARITY_EXACTLY_FOUR_ENGINE_ONLY,
    };
    use super::string::bi_string_interp;
    use super::*;
    use crate::graph::Graph;

    fn registered(arity: Arity) -> Vec<&'static str> {
        builtins()
            .iter()
            .filter(|b| b.arity == arity)
            .map(|b| b.name)
            .collect()
    }

    /// The lockstep test: every distinct special arity registered in the
    /// table must carry exactly the names its constant's verified set
    /// declares (the spec verified against live Neo4j 2026.09, riding the
    /// constant the way its requirement does) -- the independent fact the
    /// behavior test alone cannot supply. The arities with an empty
    /// `verified` set are pinned by the chain below.
    #[test]
    fn special_arity_rows_match_the_verified_sets() {
        // The distinct arities actually registered (sorted before dedup --
        // the table is sorted by name, not arity).
        let mut registered_arities: Vec<Arity> = builtins().iter().map(|b| b.arity).collect();
        registered_arities.sort_by_key(|a| (a.min, a.max));
        registered_arities.dedup();
        for arity in registered_arities {
            // An arity with no verified set is pinned instead: the floor is
            // checked by the per-row test, the clock rows come from the
            // spelling registry, and the engine-only or engine-internal
            // arities pin their one name.
            let mut expected: Vec<&str> = if arity == ARITY_AT_LEAST_ONE {
                continue;
            } else if arity == ARITY_AT_MOST_ONE {
                relate_core::temporal::clock_spellings().collect()
            } else if arity == ARITY_EXACTLY_FOUR_ENGINE_ONLY {
                vec!["bar"]
            } else if arity == ARITY_ANY_LOWERED_INTERP {
                vec!["string.interp"]
            } else {
                assert!(
                    !arity.verified.is_empty(),
                    "{arity:?}: only the floor, the clock arity and the pinned engine-only arities may carry an empty verified set"
                );
                arity.verified.to_vec()
            };
            let mut actual = registered(arity);
            actual.sort_unstable();
            expected.sort_unstable();
            assert_eq!(actual, expected, "{arity:?}");
        }
    }

    // LABS-667: a call outside its row's contract is an arity error on
    // both sides (Neo4j 42I13 shape: it names the function, the
    // requirement, and the count); a call inside it reaches the
    // implementation. The special variants are checked at every count they
    // refuse; AtLeastOne checks its floor.
    #[test]
    fn calls_outside_their_rows_contract_are_arity_errors() {
        let g = Graph::default();
        let graph = ExecGraph::read(&g);
        let row = Row::new();
        let params = BTreeMap::new();
        // The gate fires before any argument is evaluated, so only the
        // count reaches it: one (refused count, expected requirement) case.
        for builtin in builtins() {
            // The refused counts, derived from the row's own bounds: below
            // the floor (if any) and above the ceiling (if any).
            let mut counts: Vec<usize> = Vec::new();
            if builtin.arity.min > 0 {
                counts.push(0);
            }
            if let Some(max) = builtin.arity.max {
                counts.push(max + 1);
            }
            for count in counts {
                let requirement = builtin.arity.violation(count).unwrap();
                let args = vec![Expr::Int(1); count];
                let text = function(
                    &graph,
                    &row,
                    &params,
                    &FunctionName::from_name(builtin.name),
                    false,
                    &args,
                )
                .unwrap_err()
                .to_string();
                // A name the shared cross-layer contract carries answers
                // with the contract's detail (REL8-3114: the table's bounds
                // win); every other name answers with its row's wording.
                let expected = relate_core::builtin_arity(builtin.name)
                    .and_then(|contract| contract.violation(count))
                    .map(str::to_string)
                    .unwrap_or_else(|| arity_rejection(builtin.name, requirement, args.len()));
                assert!(text.contains(&expected), "{}: {text}", builtin.name);
            }
        }
    }

    /// REL8-3114's lockstep: every row whose name the shared cross-layer
    /// arity table carries accepts at least the contract's window (the
    /// contract decides; a wider row is a masked disagreement — a defect).
    #[test]
    fn registry_rows_never_narrower_than_the_shared_contract() {
        for builtin in builtins() {
            let Some(contract) = relate_core::builtin_arity(builtin.name) else {
                continue;
            };
            assert!(
                builtin.arity.min <= contract.min()
                    && builtin.arity.max.is_none_or(|max| max >= contract.max()),
                "{}: row ({:?}..{:?}) narrows the shared contract ({:?}..={:?})",
                builtin.name,
                builtin.arity.min,
                builtin.arity.max,
                contract.min(),
                contract.max(),
            );
        }
    }

    #[test]
    fn builtins_table_is_strictly_sorted() {
        assert!(
            builtins().windows(2).all(|w| w[0].name < w[1].name),
            "the builtin table must stay strictly sorted for binary_search_by_key"
        );
    }

    /// The clock and truncate row shapes sample the clock whatever their
    /// argument is, so the determinism classification derives from the shape
    /// rather than a per-row flag.
    #[test]
    fn temporal_row_shapes_are_nondeterministic() {
        for name in [
            "date.realtime",
            "time.transaction",
            "localdatetime.statement",
            "date.truncate",
            "datetime.truncate",
        ] {
            assert!(is_nondeterministic(name), "{name}");
        }
        assert!(!is_nondeterministic("datetime.fromepoch"));
        assert!(!is_nondeterministic("tostring"));
    }

    #[test]
    fn to_string_and_interp_of_a_string_share_its_payload() {
        let g = Graph::default();
        let graph = ExecGraph::read(&g);
        let payload: Arc<str> = "añ😀".into();
        let input = Value::String(Arc::clone(&payload));
        let shared = |out: Value| matches!(out, Value::String(s) if Arc::ptr_eq(&s, &payload));

        let ValueText::Scalar(text) = classify_value_text(&input) else {
            panic!("a STRING classifies as a scalar");
        };
        assert!(Arc::ptr_eq(&text, &payload));
        assert!(shared(
            bi_tostring(&graph, "toString", vec![input.clone()]).unwrap()
        ));
        assert!(shared(
            bi_tostringornull(&graph, "toStringOrNull", vec![input.clone()]).unwrap()
        ));
        assert!(shared(
            bi_string_interp(&graph, "string.interp", vec![input.clone()]).unwrap()
        ));
    }

    /// Arguments are evaluated in order and the walk stops at the first
    /// non-null value; an all-null call is null.
    #[test]
    fn first_non_null_stops_at_the_first_non_null_argument() {
        let args = [Expr::Null, Expr::Int(1), Expr::Int(2)];
        let mut seen = Vec::new();
        let value = first_non_null(&args, |arg| {
            seen.push(arg.clone());
            match arg {
                Expr::Null => Ok(Value::Null),
                Expr::Int(1) => Ok(Value::Int(1)),
                _ => Err(Error::internal("evaluated past the answer")),
            }
        })
        .unwrap();
        assert_eq!(value, Value::Int(1));
        assert_eq!(seen, vec![Expr::Null, Expr::Int(1)]);
        assert_eq!(
            first_non_null(&[Expr::Null, Expr::Null], |_| Ok(Value::Null)).unwrap(),
            Value::Null
        );
    }
}
