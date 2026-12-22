//! The front-end static argument checks for builtin calls: the literal
//! argument types and value domains the statement text decides (`vector()`
//! construction and similarity, the statically-typed input table's
//! literal half, `nullif()`/`format()` arity, `replace()`'s limit, the
//! temporal constructors' `(value, pattern)` form, quantifier/`allReduce()`
//! list operands, path-selector counts, and `IN TRANSACTIONS` concurrency).
//!
//! The statically-typed input table itself is judged by the one per-call
//! rule ([`super::static_args::check_static_input_call`]): this module's
//! battery pass calls it with the unbound environment — the literal (and
//! plan-cache placeholder) half — and the clause-ordered scoped pass
//! (`super::static_args`) adds the bindings-and-parameters half around
//! it. Both halves' rejections are compile-time `SyntaxError`s.
//!
//! Neo4j performs these during semantic analysis and reports them as
//! compile-time `SyntaxError`s: a literal of the wrong type — or a literal
//! value outside its domain — is a front-end rejection, never a row-time
//! failure. The executor keeps its runtime backstop for arguments whose type
//! is only known per row (a property read, a `CASE` result), so the two
//! classes split on "statically knowable", exactly as live Neo4j splits
//! them. Every rejection here rides the front-end boundary, which reports the
//! SyntaxError class.

use relate_core::{
    front_arity, is_valid_path_construct_arity, map_entity_mismatch_detail, LiteralValueKind,
    PreviewFeatures, Value, PATH_CONSTRUCT_ARITY,
};
use relate_error::{EngineError, ErrorKind};
use relate_model::HasSpan;
use relate_model::VectorCoordToken;
use relate_parser::{
    Clause, Concurrency, Expr, ExprKind, FunctionCallExpr, PathCount, PathSelector,
};
use std::collections::BTreeMap;

use crate::ast::stmt_ref::StmtRef;
use crate::ast::tree::{
    unparen, walk_clause_list_tree_with_clauses, walk_value_def_exprs, SubqueryDescent,
};

use super::boolean_position::boolean_operand_check;
use super::static_arithmetic::expr_is_bare_var;
use super::static_literal::{
    at_node, non_numeric_leaf_class, reject_temporal_operand, require_integer_argument,
    require_list_operand, require_static_type, static_int_value, static_literal_type,
    static_string_value, string_type_mismatch, INTEGER_ONLY, INTEGER_OR_NULL, LIST_OR_NULL,
    MAP_OR_NULL, STRING_OR_NULL,
};

/// Apply this module's static argument checks to one statement node: the
/// VALUE-definition binding expressions and the node's clauses — the
/// pairing the per-statement battery reads once, here, never as two
/// call-site halves whose order is policy the battery owns.
pub fn validate_static_call_types(
    stmt: StmtRef<'_>,
    preview: PreviewFeatures,
) -> Result<(), EngineError> {
    // The VALUE-definition expressions first (the historical battery
    // order): the node's span is the position of a call rule that names
    // no operand (ADR-0800), the same contract the clause walk keeps.
    walk_value_def_exprs(stmt.all_value_defs(), &mut |e| {
        at_node(e, check_static_call(e, preview))
    })?;
    // Every expression of this node's clause shapes (the page stages
    // included) and the two clause-shaped checks (path selectors, `IN
    // TRANSACTIONS` concurrency) — one walk, one traversal. Nested
    // statement bodies are opaque here: the validation battery already
    // visits each as its own node, so entering them would re-check every
    // body once per ancestor.
    walk_clause_list_tree_with_clauses(
        stmt.clauses(),
        SubqueryDescent::Opaque,
        // The node's span is the position of a call rule that names no
        // operand (ADR-0800).
        &mut |e| at_node(e, check_static_call(e, preview)),
        &mut check_clause_static_call,
    )
}

/// The clause-shaped static checks — the two decided per clause rather
/// than per expression: a MATCH pattern's path selectors and a subquery
/// call's `IN TRANSACTIONS` concurrency.
fn check_clause_static_call(clause: &Clause) -> Result<(), EngineError> {
    match clause {
        Clause::Match(mc) => {
            for path in &mc.pattern {
                check_path_selector(path.selector.as_ref())
                    .map_err(|error| error.located(path.span()))?;
            }
        }
        Clause::CallSubquery(cs) => {
            if let Some(in_tx) = &cs.in_transactions {
                check_concurrency(&in_tx.concurrency)
                    .map_err(|error| error.located(clause.span()))?;
            }
        }
        // Every other clause shape carries no clause-level static check;
        // its expressions were the expression visitor's.
        _ => {}
    }
    Ok(())
}

/// A path-selector count is a positive integer. The parser rejects a literal
/// zero outright; a plan-cache placeholder (the literal it replaced) and a
/// caller's parameter arrive as `PathCount::Parameter`, and only the
/// placeholder is decidable here.
fn check_path_selector(selector: Option<&PathSelector>) -> Result<(), EngineError> {
    let count = match selector {
        Some(PathSelector::Any(count)) => count.as_ref(),
        Some(PathSelector::Shortest { count, .. }) => count.as_ref(),
        _ => None,
    };
    let Some(PathCount::Parameter(name)) = count else {
        return Ok(());
    };
    match relate_core::auto_literal(name) {
        Some(Value::Int(value)) if value > 0 => Ok(()),
        Some(Value::Int(_)) => Err(EngineError::semantic(
            ErrorKind::NegativeIntegerArgument,
            "path selector count must be positive".to_string(),
        )),
        Some(_) => Err(EngineError::semantic(
            ErrorKind::InvalidArgumentType,
            "path selector count must be an integer".to_string(),
        )),
        // A caller's own parameter: the runtime resolves it.
        None => Ok(()),
    }
}

/// The `IN TRANSACTIONS` concurrency value is an integer; a statically-known
/// value of any other type (`IN null CONCURRENT TRANSACTIONS`) is a
/// compile-time type error.
fn check_concurrency(concurrency: &Concurrency) -> Result<(), EngineError> {
    let Concurrency::Value(expr) = concurrency else {
        return Ok(());
    };
    // A null concurrency is rejected here too: the value is an integer.
    require_integer_argument(expr, "concurrency", INTEGER_ONLY)
}

/// The per-node visitor for [`validate_static_call_types`].
fn check_static_call(e: &Expr, preview: PreviewFeatures) -> Result<(), EngineError> {
    match &e.kind {
        ExprKind::FunctionCall(fc) => check_static_function_call(fc),
        ExprKind::Quantifier(q) => require_list_operand(&q.list, "quantifier needs a list"),
        ExprKind::AllReduce(r) => check_all_reduce(r, preview),
        ExprKind::PathConstruct(elements) => check_path_construct_arity(elements),
        _ => Ok(()),
    }
}

/// `PATH [n1, r1, n2, ...]` requires an odd number of at least three elements;
/// the caller attaches the expression span via `at_node`.
fn check_path_construct_arity(elements: &[Expr]) -> Result<(), EngineError> {
    is_valid_path_construct_arity(elements.len())
        .then_some(())
        .ok_or_else(|| EngineError::semantic(ErrorKind::SyntaxError, PATH_CONSTRUCT_ARITY))
}

fn check_static_function_call(fc: &FunctionCallExpr) -> Result<(), EngineError> {
    let name = fc.name.with_str(str::to_ascii_lowercase);
    check_builtin_arity(&name, &fc.args)?;
    // The statically-typed input table's env-less half: the literal the
    // argument itself spells, and the plan-cache placeholder standing for
    // one — no bindings, no parameters (the empty map), no shadowed
    // binder names (the battery holds no scope a binder could shadow).
    // The clause-ordered pass (`static_args`) re-judges every call with
    // the bindings, parameters and shadows around it — the battery runs
    // first, so a rejection here is already the pass's own first error.
    super::static_args::check_static_input_call(
        &name,
        &fc.args,
        &Default::default(),
        &BTreeMap::new(),
        &Default::default(),
    )?;
    match name.as_str() {
        "vector" => check_vector_call(&fc.args),
        "vector.similarity.cosine" | "vector.similarity.euclidean" => {
            check_vector_similarity_call(&fc.args, &name)
        }
        "properties" => check_properties_argument(&fc.args),
        "keys" => check_keys_argument(&fc.args),
        "replace" => check_replace_limit(&fc.args),
        n if relate_core::temporal::is_constructor(n) => check_temporal_call(&fc.args),
        _ => Ok(()),
    }
}

/// `vector.similarity.cosine`/`vector.similarity.euclidean` take two
/// vector-shaped operands. A missing/extra argument is the runtime arity
/// rejection (a dynamic shape, not a type fault), so only the two-argument
/// form is checked here — the slice pattern states that shape once, the
/// same idiom as the sibling checks.
fn check_vector_similarity_call(args: &[Expr], name: &str) -> Result<(), EngineError> {
    let [a, b] = args else {
        return Ok(());
    };
    require_vector_operand(a, name)?;
    require_vector_operand(b, name)
}

/// `properties(x)` requires a node, relationship or map; a statically known
/// literal of another kind is the compile-time rejection (Graph9 5-7).
fn check_properties_argument(args: &[Expr]) -> Result<(), EngineError> {
    check_sole_argument(args, MAP_OR_NULL, |ty| {
        format!(
            "properties() requires a node, relationship, or map, got {}",
            ty.camel_name()
        )
    })
}

/// `keys()` reads the same operand family as `properties()`: a node, a
/// relationship or a map. Live 2026.10.1 rejects a literal of any other
/// kind at compile time (SyntaxError 22G03, `Type mismatch: expected Map,
/// Node or Relationship but was String`); `keys(null)` stays null and a
/// runtime-typed operand stays runtime-decided — the executor's runtime
/// arm refuses that one per row with the same sentence.
fn check_keys_argument(args: &[Expr]) -> Result<(), EngineError> {
    check_sole_argument(args, MAP_OR_NULL, |ty| {
        map_entity_mismatch_detail(ty.camel_name())
    })
}

/// The one single-operand gate the one-argument builtins share — the
/// map-like operand of `properties()` and `keys()`, the statically-typed
/// STRING inputs: only the one-argument shape is judged (every other count
/// defers to the arity rule), statically gated against the caller's
/// `allowed` family, with the caller's authored mismatch `detail`.
fn check_sole_argument(
    args: &[Expr],
    allowed: &[LiteralValueKind],
    detail: impl FnOnce(&LiteralValueKind) -> String,
) -> Result<(), EngineError> {
    let [arg] = args else {
        return Ok(());
    };
    require_static_type(arg, allowed, detail)
}

/// The cross-layer arity contract `relate-core` owns for `name`: a call with
/// the wrong argument count is the compile-phase
/// `InvalidNumberOfArguments` rejection. One table feeds this check and the
/// planner's rule dispatch, so the count and the authored message have one
/// home. Names with an arity contract and no further static argument check
/// (`nullif()`, `format()`) are this contract's alone — the dispatcher's
/// match lists only the names with a check behind them.
fn check_builtin_arity(name: &str, args: &[Expr]) -> Result<(), EngineError> {
    // The front's narrower share of the one arity table (REL8-3114): the
    // direction-split/signature shapes; the plain one-argument rows are the
    // planner's check, later.
    let Some(contract) = front_arity(name) else {
        return Ok(());
    };
    match contract.violation(args.len()) {
        // The contract carries the bare detail; the typed channel composes
        // the class token exactly once.
        Some(detail) => Err(EngineError::semantic(
            ErrorKind::InvalidNumberOfArguments,
            detail,
        )),
        None => Ok(()),
    }
}

/// `vector(list, dimension)` or `vector(list, dimension, coordinateType)`
/// (ADR-0822 §1: the kind is optional). The two-or-three-argument count is
/// the shared arity contract checked before this function; the parser
/// produces the coordinate type as a literal string, so its vocabulary is
/// the one static fact that exists only when the third argument is present.
fn check_vector_call(args: &[Expr]) -> Result<(), EngineError> {
    // The two-or-three shape is stated here so no longer list can pass
    // silently; any other count delegates to the canonical arity helper,
    // the one home of the contract's detail and class token.
    let (list, dimension_arg, coordinate_type) = match args {
        [list, dimension_arg] => (list, dimension_arg, None),
        [list, dimension_arg, coordinate_type] => (list, dimension_arg, Some(coordinate_type)),
        _ => return check_builtin_arity("vector", args),
    };
    if let Some((coordinate_type, coord)) =
        coordinate_type.and_then(|expr| static_string_value(expr).map(|coord| (expr, coord)))
    {
        if relate_model::VectorCoordKind::from_alias(&coord).is_none() {
            return Err(EngineError::semantic(
                ErrorKind::InvalidArgumentType,
                format!("Invalid vector inner type: {coord}"),
            )
            .located(coordinate_type.span));
        }
    }
    require_integer_argument(dimension_arg, "vector() dimension", INTEGER_OR_NULL)?;
    if let Some(dimension) = static_int_value(dimension_arg) {
        if !relate_model::VECTOR_DIMENSION_RANGE.contains(&dimension) {
            return Err(EngineError::semantic(
                ErrorKind::NumberOutOfRange,
                format!(
                    "vector() dimension must be in the range {}",
                    relate_model::dimension_range_text()
                ),
            )
            .located(dimension_arg.span));
        }
    }
    match static_literal_type(list) {
        Some(LiteralValueKind::String) => {
            if let Some(text) = static_string_value(list) {
                if coordinate_text_is_malformed(&text) {
                    return Err(EngineError::semantic(
                        ErrorKind::InvalidArgumentType,
                        "InvalidVectorCoordinates".to_string(),
                    )
                    .located(list.span));
                }
            }
            Ok(())
        }
        Some(LiteralValueKind::List) => require_numeric_list_elements(list, "vector()"),
        None | Some(LiteralValueKind::Null) => Ok(()),
        Some(ty) => Err(EngineError::semantic(
            ErrorKind::InvalidArgumentType,
            format!("vector() requires a numeric list, got {}", ty.name()),
        )
        .located(list.span)),
    }
}

/// Whether a literal coordinate string is malformed at the *input* level:
/// missing brackets, or a token the shared tokenizer classifies as
/// [`VectorCoordToken::Malformed`]. Live Neo4j reports a non-numeric but
/// valid value token (`foo`, `'x'`, `true`) as a run-time type mismatch
/// (`Neo.ClientError.Statement.TypeError`), while a malformed numeric token
/// (`6 005`) is a compile-time input error.
fn coordinate_text_is_malformed(text: &str) -> bool {
    match relate_model::VectorCoordKind::coordinate_tokens(text) {
        None => true,
        Some(tokens) => tokens
            .iter()
            .any(|token| matches!(token, VectorCoordToken::Malformed)),
    }
}

/// One operand of `vector.similarity.*`: a vector, a list of numbers, or
/// null. A literal list element of any other static type makes the list a
/// compile-time type error.
fn require_vector_operand(arg: &Expr, what: &str) -> Result<(), EngineError> {
    // A no-op for a non-list; a list literal passes the type gate below.
    require_numeric_list_elements(arg, what)?;
    require_static_type(arg, LIST_OR_NULL, |ty| {
        format!(
            "Type mismatch: expected Vector, List<Float>, List<Integer> or \
                 List<Number> but was {}",
            ty.name()
        )
    })?;
    // The temporal-constructor half of the list rule, the shared helper —
    // the vector position's own authored sentence.
    reject_temporal_operand(arg, |_| {
        "Type mismatch: expected Vector, List<Float>, List<Integer> or List<Number> \
         but was a temporal value"
            .to_string()
    })
}

/// Reject a static list literal with an element of a static non-numeric,
/// non-null type (BOOLEAN, STRING, a nested LIST, MAP, …). Unknown element
/// types (a variable, a property read) stay with the runtime.
fn require_numeric_list_elements(expr: &Expr, what: &str) -> Result<(), EngineError> {
    if let ExprKind::List(items) = &unparen(expr).kind {
        for item in items {
            if let Some(ty) = static_literal_type(item) {
                if non_numeric_leaf_class(ty) {
                    return Err(EngineError::semantic(
                        ErrorKind::InvalidArgumentType,
                        format!("{what} needs numeric lists, got {}", ty.name()),
                    )
                    .located(item.span));
                }
            }
        }
    }
    Ok(())
}

/// `replace(source, search, replace [, limit])`: a statically
/// negative limit is a compile-time value rejection. A limit of a *wrong
/// type* stays the runtime `TypeError`: the corpus pins that class for
/// `replace(…, '3')` / `replace(…, 3.0)` / `replace(…, true)` even as
/// literals, so this site deliberately does not share the literal
/// integer gate the vector dimension and the page bounds use.
fn check_replace_limit(args: &[Expr]) -> Result<(), EngineError> {
    let Some(limit) = args.get(3) else {
        return Ok(());
    };
    if static_int_value(limit).is_some_and(|value| value < 0) {
        return Err(EngineError::semantic(
            ErrorKind::InvalidArgumentValue,
            "replace limit must be non-negative".to_string(),
        )
        .located(limit.span));
    }
    Ok(())
}

/// A temporal constructor: the `(value, pattern)` form's pattern must
/// be a STRING. (A literal that cannot construct is the planner's rejection:
/// its class depends on the construction error, which the front-end boundary
/// would flatten to SyntaxError.)
fn check_temporal_call(args: &[Expr]) -> Result<(), EngineError> {
    // More than two arguments is the dispatcher's arity rejection, and the
    // zero-argument clock read has no pattern: neither is this rule's
    // business.
    if args.len() > 2 {
        return Ok(());
    }
    let Some(pattern) = args.get(1) else {
        return Ok(());
    };
    require_static_type(pattern, STRING_OR_NULL, string_type_mismatch)
}

/// `allReduce(acc = <init>, x IN <list> | <expr>, <predicate>)`: a static
/// non-list source or statically non-boolean predicate is a compile-time type
/// error. The predicate may be the accumulator itself, whose static type is
/// the init expression.
fn check_all_reduce(
    r: &relate_parser::AllReduceExpr,
    preview: PreviewFeatures,
) -> Result<(), EngineError> {
    require_list_operand(&r.list_expr, "allReduce() needs a list")?;
    // A predicate that is the accumulator itself has the init expression's
    // static type: resolve the effective predicate once.
    let predicate_is_accumulator = expr_is_bare_var(&r.predicate, &r.accumulator);
    let effective_predicate = if predicate_is_accumulator {
        &r.init_expr
    } else {
        &r.predicate
    };
    // The boolean-position policy, the same classifier the operator arms
    // and the predicate roots read; the dispatcher binds this position's
    // own operand-mismatch sentence (the literal and temporal rules
    // share it) and ADR-0715's shared coercion sentence for the list
    // rule — one sentence per rule across every boolean position, no
    // arm-by-arm restatement.
    boolean_operand_check(effective_predicate, preview).reject(|_| {
        EngineError::semantic(
            ErrorKind::InvalidArgumentType,
            "allReduce() predicate must be boolean".to_string(),
        )
        .located(effective_predicate.span)
    })
}

#[cfg(test)]
mod tests;
