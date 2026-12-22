//! The boolean-operand policy shared by the boolean operators, the
//! `AND`/`OR` short-circuit and the predicate positions (ADR-0458 §7,
//! ADR-0761).

use relate_core::{Result, Value};
use relate_ir::BinaryOp;

use super::bool_or_null;

/// The one boolean-operand policy of the boolean operators (`expr.rs`'s
/// NOT/AND/OR/XOR) and, through [`predicate_value_holds`], the predicate
/// positions (MATCH/WHERE, WITH/FILTER, HAVING, the GPM route filter, the
/// pattern engines' per-trial WHERE, the comprehension WHEREs):
/// [`bool_or_null`] plus the deprecated list/path conversion ADR-0458 §7 —
/// an empty list is false, a non-empty one (and any path, which always
/// holds at least one node) is true (ReturnAcceptance "RETURN true AND
/// list"). Every other requiring site reads [`bool_or_null`] directly, so
/// a list or path can never stand in for a quantifier predicate.
pub(crate) fn bool_operand(v: &Value, ctx: &str) -> Result<Option<bool>> {
    match v {
        Value::List(values) => Ok(Some(!values.is_empty())),
        Value::Path(_) => Ok(Some(true)),
        _ => bool_or_null(v, ctx),
    }
}

/// The connective whose decisive left value is `decisive` — the inverse of
/// [`BinaryOp::decisive_value`], so the compiled predicate program stores the decision
/// and still names the operator in a boolean-operand error.
fn connective_for(decisive: bool) -> BinaryOp {
    if decisive {
        BinaryOp::Or
    } else {
        BinaryOp::And
    }
}

/// Whether `left` decides the connective whose decisive value is `decisive`.
/// A null never decides (`null AND false` is false, `null OR true` is true),
/// and a non-boolean left raises as before — the left is read through
/// [`bool_operand`]. The one rule the scalar evaluator and the compiled
/// predicate program share.
pub(crate) fn left_decides(decisive: bool, left: &Value) -> Result<bool> {
    Ok(bool_operand(left, connective_for(decisive).as_str())? == Some(decisive))
}

/// The result `AND`/`OR` return without evaluating their right operand, or
/// `None` for any other operator or an undecided left.
pub(crate) fn short_circuit(op: BinaryOp, left: &Value) -> Result<Option<bool>> {
    let Some(decisive) = op.decisive_value() else {
        return Ok(None);
    };
    Ok(left_decides(decisive, left)?.then_some(decisive))
}

/// Whether an evaluated boolean-context predicate holds: the same runtime
/// list/path conversion the boolean operators apply (an empty list is false,
/// a non-empty list and any path true), a null never holds, and any other
/// non-boolean is the typed `InvalidArgumentType` a statically known one is
/// rejected with. The MATCH/WHERE, WITH/FILTER, HAVING, GPM route-filter,
/// pattern-engine and comprehension predicate positions read this one
/// helper; the list-quantifier's inner WHERE keeps [`bool_or_null`].
/// Named apart from [`predicate_holds`] (the expression-level form).
pub(crate) fn predicate_value_holds(v: &Value) -> Result<bool> {
    Ok(bool_operand(v, "predicate")? == Some(true))
}
