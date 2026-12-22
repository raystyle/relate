//! Compile-time checks decidable from *literal* operand types — plus the
//! temporal-returning builtin family's declared result domain and, in
//! boolean positions, the derived result types of [`super::static_result`]
//! — and the
//! literal-type vocabulary ([`super::static_literal`]) they share:
//! boolean-operator operands, unary-minus temporal operands, `IN` list
//! operands, and quantifier-variable arithmetic over a statically
//! non-numeric list literal. The builtin-call
//! argument rules — `properties()` and the rest — live in
//! [`super::static_calls`]; page bounds live in [`super::page_bounds`], the
//! `reduce()`/`allReduce()` accumulator rules in [`super::static_reduce`]. Everything whose
//! type depends on runtime data is deliberately left to the runtime evaluator.

use relate_core::PreviewFeatures;
use relate_error::{EngineError, ErrorKind};
use relate_parser::{Clause, Expr, ExprKind};

use crate::ast::boolean_slot::{for_each_boolean_slot, BooleanSlot};
use crate::ast::collect::for_each_pattern_where;
use crate::ast::stmt_ref::StmtRef;
use crate::ast::tree::{walk_clause_list_tree_with_clauses, walk_value_def_exprs, SubqueryDescent};

use super::boolean_position::{reject_boolean_operand, reject_boolean_predicate};
use super::static_arithmetic::check_quantifier_arithmetic;
use super::static_literal::{
    at_node, is_concat_operator, is_negate_operator, is_regex_operator, reject_static_type_in,
    reject_temporal_operand, require_list_operand, require_static_type_kind, string_type_mismatch,
    STRING_DENIED, STRING_OR_LIST_OR_NULL, STRING_OR_NULL,
};
use super::static_reduce::{
    check_all_reduce_accumulator_type, check_reduce_accumulator_type,
    check_reduce_temporal_arithmetic,
};

/// One boolean position's operand contract, stated once: the rules'
/// authored rejections through the dispatcher
/// ([`super::boolean_position::BooleanOperandCheck::reject`]) — the
/// operand-mismatch sentence (a literal's kind and a derived type, a
/// temporal kind or a union included, render one shape through
/// [`boolean_mismatch`]) and the builtin rule's reference-server coercion sentence
/// (ADR-0715's, in the dispatcher). The operator arms read this;
/// positions that pin their own operand-mismatch sentence (`static_calls`'
/// `allReduce()` predicate) read [`boolean_operand_check`] and the
/// dispatcher directly.
fn require_boolean_operand(operand: &Expr, preview: PreviewFeatures) -> Result<(), EngineError> {
    reject_boolean_operand(operand, preview, &|_| None)
}

/// `||` admits strings and lists, plus NULL. Its rejection carries the
/// `TypeError` class Neo4j reports for the concatenation mismatch,
/// not the `SyntaxError` the other static operand checks use.
fn require_string_or_list_literal_operand(operand: &Expr) -> Result<(), EngineError> {
    require_static_type_kind(
        operand,
        STRING_OR_LIST_OR_NULL,
        ErrorKind::InvalidConcatenationOperand,
        |ty| {
            format!(
                "Type mismatch: expected String or List but was {}",
                ty.name()
            )
        },
    )
}

/// `=~` compares strings; a statically-known non-string operand is the
/// compile-time 42001 live Neo4j reports (`WHERE a.age =~ 13`, cause 22NB1).
fn require_string_literal_operand(operand: &Expr) -> Result<(), EngineError> {
    require_static_type_kind(
        operand,
        STRING_OR_NULL,
        ErrorKind::UnexpectedSyntax,
        string_type_mismatch,
    )
}

/// A range subscript is a list operation: a statically-known STRING operand
/// is the compile-time half of the single-index subscript's runtime
/// rejection — the one [`relate_core::SUBSCRIPT_LIST_OR_MAP_DETAIL`]
/// sentence, this layer choosing the class. Live Neo4j 2026.11 (Cypher 25)
/// reports the mismatch during semantic analysis (`Type mismatch: expected
/// List<T> but was String`), where Relate's runtime answered the substring.
/// Every other operand keeps its per-row slice: null and lists are answers,
/// an undecided type (a variable, a parameter) is the runtime's, and a
/// statically-known non-string literal already errors there — so the string
/// form's silent substring is this rule's one removal. The decision is
/// [`super::static_literal::reject_static_type_in`]'s, the deny-set gate
/// beside the allowed-set family.
fn reject_string_slice_operand(operand: &Expr) -> Result<(), EngineError> {
    reject_static_type_in(
        operand,
        STRING_DENIED,
        ErrorKind::InvalidArgumentType,
        || relate_core::SUBSCRIPT_LIST_OR_MAP_DETAIL.to_string(),
    )
}

/// Compile-time type checking for operators/functions whose operand type is
/// statically knowable: from a *literal*, or — the one exception — from the
/// temporal-returning builtin family's declared result domain, which no
/// argument list can change. Live Neo4j rejects these during semantic
/// analysis (a compile-time `SyntaxError: InvalidArgumentType`), not at
/// runtime — so `RETURN NOT [1]`, `RETURN 1 IN 2`, and `RETURN properties(1)`
/// are compile errors. This validator reproduces exactly that boundary and
/// leaves every operand whose type is only known per row (a variable, a
/// parameter, any other function result, …) to the runtime evaluator, so no
/// valid query is affected. It rides the shared clause walk
/// ([`walk_clause_list_tree_with_clauses`]) over every clause shape's
/// expressions — the `MERGE` `ON CREATE`/`ON MATCH SET` values, `FOREACH`
/// lists, `CALL` arguments and `WHERE`, `SKIP`/`LIMIT` bounds and write-clause
/// property maps included — exactly as [`super::static_calls`]' pass does;
/// nested statement bodies stay opaque, because the validation battery already
/// visits each as its own node.
///
/// Covered:
/// - `NOT` / `AND` / `OR` / `XOR` require boolean operands — a literal of
///   another kind, or a temporal-returning builtin call (a constructor, a
///   clock spelling like `date.realtime()`, an accessor like
///   `duration.between()` — whose declared result domain is one temporal
///   value or null, never a boolean), so the absorbing-constant fold can
///   no longer swallow the mismatch next to `OR true` / `AND false`.
/// - unary `-` requires a number: a temporal-returning builtin call
///   (constructor or accessor) is the compile-time mismatch naming its
///   kind, never a negated temporal value.
/// - `x IN <list>` requires a list right operand.
/// - `x IN <temporal-returning builtin call>` rejects the same way: the
///   family's declared result domain is one temporal value or null, never
///   a list.
/// - A list comprehension in a boolean position (a predicate root or a
///   boolean-operator operand) is a statically-known LIST type the
///   reference server refuses during semantic analysis: the list rule's
///   one coercion sentence under the `SyntaxError` class, naming the
///   `NOT isEmpty(…)` remedy — however the list arrived (a construction,
///   a list-returning call, a binding — live 2026.10.2 answers the one
///   sentence for every arm).
/// - An aggregating operand is deliberately out of this pass: it is
///   position-blind, so an aggregate's boolean typing (a projection
///   item's, live 2026.10.2) is the scope-ordered pass's to state, and
///   every other position's aggregate keeps the aggregation-placement
///   rules' own answer.
/// - A boolean position (a predicate root or a boolean-operator operand)
///   rejects a derived non-boolean result type the same way: a builtin
///   call's declared return (`WHERE size(n.name)`), an arithmetic result
///   — a union over operands of unknown type (`WHERE null * 2`: `Float,
///   Integer or Duration`) — whatever the row count
///   ([`super::static_result`]).
///
/// Apply this module's static operator checks to one statement node: the
/// VALUE-definition binding expressions and the node's clauses — the
/// pairing the per-statement battery reads once, here, never as two
/// call-site halves whose order is policy the battery owns.
pub fn validate_static_operator_types(
    stmt: StmtRef<'_>,
    preview: PreviewFeatures,
) -> Result<(), EngineError> {
    // The VALUE-definition expressions first (the historical battery
    // order): an operand-level gate has already located its own
    // rejection; the node's span is the fallback for a rule that names
    // no operand (ADR-0800), the same contract the clause walk keeps.
    walk_value_def_exprs(stmt.all_value_defs(), &mut |e| {
        at_node(e, check_static_operator_types(e, preview))
    })?;
    walk_clause_list_tree_with_clauses(
        stmt.clauses(),
        SubqueryDescent::Opaque,
        // An operand-level gate has already located its own rejection; the
        // node's span is the fallback for a rule that names no operand
        // (ADR-0800).
        &mut |e| at_node(e, check_static_operator_types(e, preview)),
        &mut |c| check_where_root(c, preview),
    )
}

/// ADR-0715's predicate-position roots: the `WHERE` of a `MATCH`, `WITH`
/// or `CALL … YIELD … WHERE` (the one table: [`Clause::predicate_where`]),
/// a pattern's own element `WHERE`s (`(n WHERE …)`, a group's trailing
/// `WHERE`), and a standalone conditional's `WHEN` predicates — each is
/// itself a boolean position, so its root expression answers the same
/// rejections the operator operands get (the list rule's arms, the
/// operand-mismatch rule over a derived type, an arithmetic operand
/// error), and — since the temporal rule joined the policy — the same
/// operand-mismatch rejection: a bare `WHERE date('2024-01-01')` is the
/// compile-time `Type mismatch` live's semantic analysis reports, not a
/// runtime TypeError one operator short. A literal *spelling* is
/// deliberately left alone here: that root rejection is the planner's own
/// (its 42N06 SyntaxError class is pinned), so a bare `WHERE 1` keeps the
/// planner's sentence. The planner knows only literal spellings, so every
/// other operand answers the policy like everywhere else: `WHERE 1 + 1`,
/// `WHERE size(n.name)`, `WHERE null * 2`. Nested boolean positions
/// inside the root (an `AND`, a `NOT`, a `CASE WHEN`) are the expression
/// visitor's.
fn check_where_root(clause: &Clause, preview: PreviewFeatures) -> Result<(), EngineError> {
    // The clause's own predicate WHERE root.
    if let Some(expr) = clause.predicate_where() {
        check_predicate_root(expr, preview)?;
    }
    // A MATCH pattern's element WHEREs — the per-element and per-group
    // predicates (live 2026.10.2 types them like every other predicate
    // root: `MATCH (n WHERE size('a'))` is `… but was Integer`).
    if let Clause::Match(mc) = clause {
        for_each_pattern_where(&mc.pattern, &mut |expr| check_predicate_root(expr, preview))?;
    }
    // A standalone conditional's WHEN predicates (live 2026.10.2:
    // `WHEN 1 THEN …` is `… but was Integer`).
    if let Clause::Conditional(cc) = clause {
        for branch in &cc.branches {
            check_predicate_root(&branch.predicate, preview)?;
        }
    }
    Ok(())
}

/// One predicate root's boolean-position answer, with the literal
/// carve-out: a literal *spelling* keeps the planner's own pinned
/// rejection, every other operand answers the policy — the one
/// predicate-slot policy ([`super::boolean_position::reject_boolean_predicate`]),
/// env-less.
fn check_predicate_root(expr: &Expr, preview: PreviewFeatures) -> Result<(), EngineError> {
    reject_boolean_predicate(expr, preview, &|_| None)
}

/// The per-node visitor for [`validate_static_operator_types`]: the one
/// boolean-slot enumeration answers every structural boolean position
/// the node carries (an operator's operands — no carve-out — and the
/// nested predicate roots, carve-out included), then the node's own
/// non-boolean rules.
fn check_static_operator_types(e: &Expr, preview: PreviewFeatures) -> Result<(), EngineError> {
    for_each_boolean_slot(e, &mut |operand, slot| match slot {
        BooleanSlot::Operand => require_boolean_operand(operand, preview),
        BooleanSlot::Predicate => check_predicate_root(operand, preview),
    })?;
    match &e.kind {
        // Unary `-` reads a number: the temporal-returning builtin
        // family's declared domain (one temporal value or null) never is
        // one, so negating it is the compile-time mismatch naming the
        // kind — the runtime used to negate the value instead. The one
        // temporal-domain gate the list positions read
        // ([`reject_temporal_operand`]) owns the rejection; this
        // position's sentence names the classified kind.
        ExprKind::Unary(u) if is_negate_operator(u.op) => {
            reject_temporal_operand(&u.expr, |kind| {
                relate_core::negate_mismatch_detail(kind.camel_name())
            })?
        }
        // `||` concatenates strings or lists; any other statically-known
        // literal operand is the compile-time type mismatch live Neo4j
        // reports (42001 with cause 22NB1: "expected to be STRING or LIST
        // but was 'INTEGER'").
        ExprKind::Binary(b) if is_concat_operator(b.op) => {
            require_string_or_list_literal_operand(&b.left)?;
            require_string_or_list_literal_operand(&b.right)?;
        }
        // `=~` compares strings; a statically-known non-string operand is
        // the compile-time 42001 live Neo4j reports
        // (`WHERE a.age =~ 13`, cause 22NB1).
        ExprKind::Comparison(c) if is_regex_operator(c.op) => {
            require_string_literal_operand(&c.left)?;
            require_string_literal_operand(&c.right)?;
        }
        // The `IN` list rule: one position contract, both halves stated in
        // the shared `require_list_operand` gate.
        ExprKind::In(ie) => require_list_operand(&ie.list, "IN requires a list")?,
        // The range-subscript string rule: `expr[from..to]` over a
        // statically-known STRING operand is the compile-time list
        // requirement; the single-index form keeps its runtime rejection.
        ExprKind::Subscript(s) if s.kind.is_slice() => reject_string_slice_operand(&s.expr)?,
        // A list quantifier's arithmetic rule: its decision lives in
        // `static_arithmetic` beside every piece it reads.
        ExprKind::Quantifier(q) => check_quantifier_arithmetic(q)?,
        // The `reduce` static rules, one arm per policy in
        // `static_reduce`: the temporal-arithmetic fault (probed 2026.10.1,
        // `reduce(a = 1, b in [date()] | a + b)` -> 42001 SyntaxError) and
        // the accumulator/body unification (`reduce(a = 1, b in ['s'] |
        // 's')` -> 22G03). Only statically decidable shapes qualify; every
        // other operand shape keeps the executor's runtime TypeError.
        ExprKind::Reduce(r) => {
            check_reduce_temporal_arithmetic(r)?;
            check_reduce_accumulator_type(r)?;
        }
        // `allReduce`'s reduction step unifies with its accumulator up to
        // coercion only (`allReduce(r = 1, x IN [] | 1.5, false)` -> 22G03).
        ExprKind::AllReduce(r) => check_all_reduce_accumulator_type(r)?,
        _ => {}
    }
    Ok(())
}

/// Parse `query`, run only the narrow static operator/type pass, and return
/// its verdict. The one test entry point for this pass; the sibling static
/// rules' tests call it too rather than re-encoding the call.
#[cfg(test)]
pub(super) fn parse_and_check_static_ops(query: &str) -> Result<(), EngineError> {
    let stmt = relate_parser::parse(query).expect("parse");
    validate_static_operator_types(StmtRef::Real(&stmt), PreviewFeatures::none())
}

/// The shared contract every static-rule rejection asserts, stated once:
/// the refusal is compile-time (a `Semantic` error) under the rule's own
/// kind. Returns the error so each rule's test adds only its own facet on
/// top (the detail it carries, the class it maps to). The one home, beside
/// the pass's own entry point — the sibling rules' test helpers
/// (`static_reduce`'s temporal-fault assert) call it too.
#[cfg(test)]
pub(super) fn static_rejection(query: &str, kind: ErrorKind) -> EngineError {
    let err = parse_and_check_static_ops(query)
        .expect_err(&format!("`{query}` must be rejected statically"));
    assert!(
        matches!(err, EngineError::Semantic { .. }),
        "`{query}` must fail at compile time (Semantic), got {err:?}"
    );
    assert_eq!(err.kind(), kind, "`{query}` must carry the {kind:?} detail");
    err
}

/// The reference server's list-coercion sentence, hand-spelled once for
/// the comprehension rule's tests (a pin never composes its expectation
/// from the production helper it pins) — the integration file's
/// `COERCION` convention, at this pass's own test home.
#[cfg(test)]
pub(super) const COERCION: &str =
    "Coercion of list to boolean is not allowed. Please use `NOT isEmpty(...)` instead.";

#[cfg(test)]
mod tests;
