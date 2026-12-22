//! The `reduce()`/`allReduce()` static type rules — front-end faults live Neo4j's type
//! checker raises during semantic analysis, one home
//! per policy, each reading the shared literal-type vocabulary in
//! `static_literal` and dispatched from `static_types`:
//!
//! * the temporal-arithmetic fault — a numerically-initialised accumulator
//!   whose body applies an arithmetic operator to an element of a list
//!   *literal* of temporal constructor calls (`reduce(a = 1, b in [date()] |
//!   a + b)` -> 42001 `SyntaxError`): no arithmetic on a temporal yields a
//!   number, so the body is either an operator type error or a temporal
//!   result the numeric accumulator cannot absorb;
//! * the accumulator/body unification — when both sides have decided static
//!   types, the body's type must be one the accumulator can absorb
//!   (`reduce(a = 1, b in ['s'] | 's')` -> 22G03 `Type mismatch:
//!   accumulator is Integer but expression has type String`);
//! * the `allReduce()` accumulator/reduction unification — the same rule
//!   up to coercion only (`allReduce(r = 1, x IN [] | 1.5, false)` -> 22G03
//!   `Type mismatch: accumulator is Integer but reduction has type Float`).
//!
//! Only the statically decidable shapes qualify; every other operand type
//! stays runtime-decided.

use relate_core::LiteralValueKind;
use relate_error::{EngineError, ErrorKind};
use relate_names::SmallName;
use relate_parser::{AllReduceExpr, Expr, ExprKind, ReduceExpr};

use crate::ast::tree::unparen;

use super::static_arithmetic::applies_arithmetic_to_var;
use super::static_literal::{
    is_arithmetic_op, static_list_element_kinds, static_literal_type, static_type_in,
};

/// Whether `list` is a non-empty list *literal* whose every element is a call
/// to a temporal constructor (`date`, `datetime`, `localtime`, `localdatetime`,
/// `time`, `duration` — the name table is `relate_core::temporal`'s). Such a
/// list binds its `reduce` variable to a temporal value on every iteration.
fn list_literal_all_temporal(list: &Expr) -> bool {
    let ExprKind::List(items) = &unparen(list).kind else {
        return false;
    };
    !items.is_empty()
        && items.iter().all(|item| {
            matches!(&unparen(item).kind,
                ExprKind::FunctionCall(fc) if fc.name.with_str(relate_core::temporal::is_constructor))
        })
}

/// `reduce(acc = <numeric>, v IN [<temporal>…] | <body>)`: the front-end type
/// fault live Neo4j raises when the body does arithmetic on the statically
/// temporal element. No arithmetic on a temporal yields a number, so the pair
/// is either an operator type error or a temporal result the numeric
/// accumulator cannot absorb — live rejects both. The find is the shared
/// [`applies_arithmetic_to_var`] over the arithmetic vocabulary (the binder-
/// shadowing walk defers a rebinding nested scope to the runtime backstop).
pub(super) fn check_reduce_temporal_arithmetic(r: &ReduceExpr) -> Result<(), EngineError> {
    if !static_literal_type(&r.init_expr).is_some_and(LiteralValueKind::is_numeric) {
        return Ok(());
    }
    if !list_literal_all_temporal(&r.list_expr) {
        return Ok(());
    }
    let faulty = r
        .variable
        .with_str(|element| applies_arithmetic_to_var(&r.expression, element, is_arithmetic_op));
    if !faulty {
        return Ok(());
    }
    Err(EngineError::semantic(
        ErrorKind::InvalidArgumentType,
        "Type mismatch: expected Float, Integer, String or List<T> but was a temporal value",
    )
    .located(r.expression.span))
}

/// `reduce(acc = <literal>, v IN <list> | <body>)`: the accumulator/body
/// type unification — when both sides have decided static types, the
/// body's type must be one the accumulator can absorb. Live 2026.10.1
/// rejects `reduce(a = 1, b in ['s'] | 's')` at compile time (SyntaxError
/// 22G03, `Type mismatch: accumulator is Integer but expression has type
/// String`), and the same for a body whose arithmetic resolves to String
/// — the `+` is not the fault (`1 + 's'` is `'1s'`), the mismatch is what
/// the accumulator cannot absorb. Numeric kinds absorb each other and a
/// null body absorbs into anything; only statically decidable shapes
/// qualify, and the temporal pair keeps
/// [`check_reduce_temporal_arithmetic`]'s own text.
pub(super) fn check_reduce_accumulator_type(r: &ReduceExpr) -> Result<(), EngineError> {
    check_accumulator_type(
        ReduceParts {
            accumulator: &r.accumulator,
            init: &r.init_expr,
            variable: &r.variable,
            list: &r.list_expr,
            body: &r.expression,
        },
        AccumulatorRule::Reduce,
    )
}

/// `allReduce(acc = <literal>, v IN <list> | <step>, <predicate>)`: the
/// reduction step must have the accumulator's type, up to coercion only —
/// live rejects `allReduce(r = 'a', x IN [1] | 2, true)` and
/// `allReduce(r = 1, x IN [] | 1.5, false)` at compile time (`Type
/// mismatch: accumulator is Integer but reduction has type Float`), where
/// `reduce()` converts between the numeric kinds.
pub(super) fn check_all_reduce_accumulator_type(r: &AllReduceExpr) -> Result<(), EngineError> {
    check_accumulator_type(
        ReduceParts {
            accumulator: &r.accumulator,
            init: &r.init_expr,
            variable: &r.variable,
            list: &r.list_expr,
            body: &r.expression,
        },
        AccumulatorRule::AllReduce,
    )
}

/// The accumulator-bearing shape `reduce` and `allReduce` share.
struct ReduceParts<'a> {
    accumulator: &'a SmallName,
    init: &'a Expr,
    variable: &'a SmallName,
    list: &'a Expr,
    body: &'a Expr,
}

/// Which accumulator/body unification applies: `reduce()` converts between
/// the numeric kinds, `allReduce()` admits coercion only.
#[derive(Clone, Copy)]
enum AccumulatorRule {
    Reduce,
    AllReduce,
}

impl AccumulatorRule {
    /// Whether an accumulator of kind `acc` takes a body of kind `body`: the
    /// same kind or a null on either side, then the rule's own widening —
    /// `reduce()` the whole numeric family, `allReduce()` the reference's
    /// coercions only (Integer to Float, List to Boolean), never the
    /// Float-to-Integer narrowing.
    fn fits(self, acc: LiteralValueKind, body: LiteralValueKind) -> bool {
        use LiteralValueKind::{Boolean, Float, Integer, List, Null};
        if acc == body || acc == Null || body == Null {
            return true;
        }
        match self {
            Self::Reduce => acc.is_numeric() && body.is_numeric(),
            Self::AllReduce => matches!((acc, body), (Float, Integer) | (Boolean, List)),
        }
    }

    /// The body's name in the rule's mismatch sentence.
    fn body_noun(self) -> &'static str {
        match self {
            Self::Reduce => "expression",
            Self::AllReduce => "reduction",
        }
    }
}

/// The one accumulator/body unification: when the init literal and the
/// body have decided kinds — the body resolved through the one resolver
/// with the accumulator and element variables bound to theirs — the body
/// must fit the accumulator under `rule`. An element variable spelled like
/// the accumulator shadows it in the body; a runtime-decided side defers to
/// the runtime.
fn check_accumulator_type(
    parts: ReduceParts<'_>,
    rule: AccumulatorRule,
) -> Result<(), EngineError> {
    let Some(acc_ty) = static_literal_type(parts.init) else {
        return Ok(());
    };
    let elem_ty = uniform_list_element_type(parts.list);
    let Some(body_ty) = static_type_in(parts.body, &|name| {
        if name == parts.variable {
            elem_ty
        } else if name == parts.accumulator {
            Some(acc_ty)
        } else {
            None
        }
    }) else {
        return Ok(());
    };
    if rule.fits(acc_ty, body_ty) {
        return Ok(());
    }
    Err(EngineError::semantic(
        ErrorKind::InvalidArgumentType,
        format!(
            "Type mismatch: accumulator is {} but {} has type {}",
            acc_ty.camel_name(),
            rule.body_noun(),
            body_ty.camel_name()
        ),
    )
    .located(parts.body.span))
}

/// The uniform element kind of a list *literal* (or its plan-cache
/// placeholder): every element statically typed and all the same kind.
/// A mixed or untyped list binds its element variably, so the body's type
/// stays runtime-decided.
fn uniform_list_element_type(list: &Expr) -> Option<LiteralValueKind> {
    let kinds = static_list_element_kinds(list)?;
    let first = *kinds.first()?;
    if kinds.iter().all(|kind| *kind == first) {
        first
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::tree::tests::return_expr_of;
    use crate::validate::static_types::{parse_and_check_static_ops, static_rejection};

    fn assert_temporal_fault(query: &str) {
        static_rejection(query, ErrorKind::InvalidArgumentType);
    }

    fn assert_untouched(query: &str) {
        assert!(
            parse_and_check_static_ops(query).is_ok(),
            "`{query}` must not be rejected by the static pass"
        );
    }

    fn assert_all_reduce_mismatch(query: &str, text: &str) {
        let err = static_rejection(query, ErrorKind::InvalidArgumentType);
        assert!(
            err.to_string().contains(text),
            "`{query}` must carry `{text}`, got {err}"
        );
    }

    #[test]
    fn numeric_accumulator_with_temporal_element_is_a_compile_time_fault() {
        // Every operator in both orders, over every temporal constructor: live
        // rejects each one at compile time (a type error, or for duration
        // scaling a body type that is not the accumulator's).
        for op in ["+", "-", "*", "/", "%", "^"] {
            for ctor in [
                "date()",
                "datetime()",
                "time()",
                "localtime()",
                "localdatetime()",
                "duration('P1D')",
            ] {
                for body in [format!("a {op} b"), format!("b {op} a")] {
                    assert_temporal_fault(&format!(
                        "RETURN reduce(a = 1, b in [{ctor}] | {body}) AS r"
                    ));
                }
            }
        }
        // A float accumulator and a multi-element list are the same fault, and
        // a nested operator node is reached too.
        for query in [
            "RETURN reduce(a = 1.0, b in [date()] | a + b) AS r",
            "RETURN reduce(a = 1, b in [date(), date()] | a + b) AS r",
            "RETURN reduce(a = 1, b in [date()] | (a + b) * 2) AS r",
        ] {
            assert_temporal_fault(query);
        }
        // Any other operand of the temporal element is the same fault: no
        // arithmetic on a temporal yields the numeric accumulator's type.
        for body in ["b + b", "b + null", "b + 'x'", "b + [1]", "b - b"] {
            assert_temporal_fault(&format!(
                "RETURN reduce(a = 1, b in [date()] | {body}) AS r"
            ));
        }
        assert_temporal_fault("RETURN reduce(a = 1, b in [duration('P1D')] | b - b) AS r");
    }

    #[test]
    fn non_temporal_or_non_numeric_accumulator_is_untouched() {
        // (`reduce(a = 1, b in ['s'] | a + b)` — the `+` resolves to String —
        // used to sit here as concatenation-allowed; live 2026.10.1 rejects
        // it as the accumulator/body mismatch, pinned by
        // `an_integer_accumulator_rejects_a_string_body`.)
        for query in [
            // A numeric element is valid arithmetic.
            "RETURN reduce(a = 1, b in [1, 2] | a + b) AS r",
            // A string accumulator concatenates the temporal element.
            "RETURN reduce(a = 'x', b in [date('2020-01-01')] | a + b) AS r",
            // A list accumulator appends the temporal element.
            "RETURN reduce(a = [1], b in [date()] | a + b) AS r",
            // A runtime-typed list: the element type is not statically known.
            "RETURN reduce(a = 1, b in $xs | a + b) AS r",
            // The body never combines the element with the accumulator.
            "RETURN reduce(a = 1, b in [date()] | a + 1) AS r",
            // A nested binder rebinding the element name is not decidable here.
            "RETURN reduce(a = 1, b in [date()] | a + reduce(b = 1, c IN [1] | b + 1)) AS r",
        ] {
            assert_untouched(query);
        }
    }

    #[test]
    fn helper_reads_only_a_non_empty_temporal_list_literal() {
        let all_temporal =
            |q: &str| list_literal_all_temporal(&return_expr_of(&format!("RETURN {q}")));
        assert!(all_temporal("[date()]"));
        assert!(all_temporal("[duration('P1D')]"));
        assert!(all_temporal("[date(), duration('P1D')]"));
        assert!(!all_temporal("[]"));
        assert!(!all_temporal("[1]"));
        assert!(!all_temporal("[date('2020-01-01'), 1]"));
        assert!(!all_temporal("$xs"));
    }

    /// REL8-2289: the accumulator/body unification — live's 22G03 text for
    /// the string-body-over-integer-accumulator pair, in both the literal
    /// body and the arithmetic-body spellings, and the absorbed shapes that
    /// stay green.
    #[test]
    fn an_integer_accumulator_rejects_a_string_body() {
        for query in [
            "RETURN reduce(a = 1, b in ['s'] | 's') AS r",
            // The element shadowing the accumulator leaves a literal body
            // decided.
            "RETURN reduce(a = 1, a in [1] | 's') AS r",
            "RETURN reduce(a = 0, b in ['a', 'b'] | a + b) AS r",
        ] {
            let err = parse_and_check_static_ops(query)
                .expect_err(&format!("expected a compile-time fault for `{query}`"));
            assert!(
                err.to_string().contains(
                    "Type mismatch: accumulator is Integer but expression has type String"
                ),
                "`{query}` must carry live's 22G03 text, got {err}"
            );
        }
    }

    #[test]
    fn absorbable_reducer_bodies_stay_green() {
        for query in [
            "RETURN reduce(a = 1, b in [1, 2] | a + b) AS r",
            "RETURN reduce(a = 1.0, b in [1] | a + b) AS r",
            "RETURN reduce(a = 1, b in [1] | a * b) AS r",
            "RETURN reduce(a = 'x', b in ['s'] | b) AS r",
            "RETURN reduce(a = null, b in ['s'] | b) AS r",
            "RETURN reduce(a = 1, b in ['s'] | null) AS r",
            "RETURN reduce(a = 1, b in [] | a) AS r",
            // The canonical string-reduce idiom: the list accumulator
            // appends each element (`add`'s container arm), so the body's
            // type over containers is runtime-decided — never a String.
            "RETURN reduce(s = [], x IN ['a', 'b'] | s + x) AS r",
            // `+` with a null element propagates null at runtime — the
            // pair is runtime-decided, never a typed mismatch.
            "RETURN reduce(a = 1, b in [null] | a + b) AS r",
            "RETURN reduce(a = 1, b in ['s'] | a + null) AS r",
            // An element spelled like the accumulator shadows it in the
            // body.
            "RETURN reduce(a = 1, a in [2] | a) AS r",
            "RETURN reduce(a = 1, a in $xs | a) AS r",
        ] {
            assert_untouched(query);
        }
    }

    #[test]
    fn all_reduce_rejects_a_reduction_the_accumulator_cannot_take() {
        for (query, text) in [
            (
                "RETURN allReduce(r = 1, x IN [1.5] | r + x, true) AS c",
                "Type mismatch: accumulator is Integer but reduction has type Float",
            ),
            (
                "RETURN allReduce(r = 1, x IN ['s'] | x, true) AS c",
                "Type mismatch: accumulator is Integer but reduction has type String",
            ),
            (
                "RETURN allReduce(r = true, x IN [1] | 1, r) AS c",
                "Type mismatch: accumulator is Boolean but reduction has type Integer",
            ),
            // The element shadows the accumulator, so the step reads the
            // String element.
            (
                "RETURN allReduce(r = 1, r IN ['s'] | r, true) AS c",
                "Type mismatch: accumulator is Integer but reduction has type String",
            ),
        ] {
            assert_all_reduce_mismatch(query, text);
        }
    }

    #[test]
    fn all_reduce_reductions_the_accumulator_takes_stay_green() {
        for query in [
            "RETURN allReduce(r = 0, x IN [1, 2] | r + x, r < 5) AS c",
            "RETURN allReduce(r = 0.0, x IN [1, 2] | r + x, r < 5) AS c",
            "RETURN allReduce(r = 'a', x IN ['b'] | r + x, true) AS c",
            "RETURN allReduce(r = null, x IN [1] | 's', true) AS c",
            "RETURN allReduce(r = 1, x IN [1] | null, true) AS c",
            "RETURN allReduce(r = [], x IN [1] | r + x, true) AS c",
            // A list step coerces into a boolean accumulator.
            "RETURN allReduce(r = true, x IN [1] | [x], true) AS c",
            // Runtime-decided steps: a parameter list, a mixed-kind list,
            // and an element shadowing the accumulator over a parameter.
            "RETURN allReduce(r = 1, x IN $xs | x, true) AS c",
            "RETURN allReduce(r = 1, x IN [1, 'a'] | x, true) AS c",
            "RETURN allReduce(r = 1, r IN $xs | r, true) AS c",
        ] {
            assert_untouched(query);
        }
    }
}
