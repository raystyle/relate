//! The constant `false` fold: whether a predicate is statically `false`
//! under three-valued logic. Leaves come from the statically-known
//! literal vocabulary ([`super::static_arg_value`]); this module adds the
//! operators over them. It answers `false` only — `null`, an unknown
//! value, and anything that depends on a row, a caller's parameter or a
//! runtime function are never constant `false`.

use std::cmp::Ordering;

use relate_core::{negate_number, Value};
use relate_ir::{BinaryOp, Expr, UnaryOp};

use super::{literal_kind, static_arg_value, LiteralKind};

/// Whether `expr` folds to the constant `false`.
pub(crate) fn is_const_false(expr: &Expr) -> bool {
    matches!(fold(expr), Some(Value::Bool(false)))
}

/// The value of `expr` when it is a statically-known `Bool`, `Null`, `Int`
/// or `Float` or an operator over those; `None` for anything else. A
/// plan-cache placeholder resolves only while its literals are installed
/// ([`relate_core::AutoLiteralGuard`]); otherwise it is unknown, which
/// keeps a statement a write — the safe side.
fn fold(expr: &Expr) -> Option<Value> {
    match expr {
        Expr::Unary { op, expr } => fold_unary(*op, fold(expr)?),
        Expr::Binary { op, left, right } => fold_binary(*op, fold(left), fold(right)),
        leaf => static_arg_value(leaf).filter(|value| {
            matches!(
                literal_kind(value),
                LiteralKind::Bool | LiteralKind::Null | LiteralKind::Int | LiteralKind::Float
            )
        }),
    }
}

fn fold_unary(op: UnaryOp, operand: Value) -> Option<Value> {
    match (op, operand) {
        (UnaryOp::Not, Value::Bool(value)) => Some(Value::Bool(!value)),
        (UnaryOp::Not, Value::Null) => Some(Value::Null),
        (UnaryOp::Plus, number @ (Value::Int(_) | Value::Float(_))) => Some(number),
        (UnaryOp::Minus, number) => negate_number(&number),
        (UnaryOp::Not | UnaryOp::Plus | UnaryOp::IsNull | UnaryOp::IsNotNull, _) => None,
    }
}

fn fold_binary(op: BinaryOp, left: Option<Value>, right: Option<Value>) -> Option<Value> {
    match op {
        BinaryOp::And | BinaryOp::Or => fold_short_circuit(op, left, right),
        BinaryOp::Xor => three_valued(left?, right?, |a, b| a != b),
        BinaryOp::Add => int_arith(left?, right?, i64::checked_add),
        BinaryOp::Sub => int_arith(left?, right?, i64::checked_sub),
        BinaryOp::Mul => int_arith(left?, right?, i64::checked_mul),
        BinaryOp::Eq => compare(left?, right?, |ord| ord == Ordering::Equal),
        BinaryOp::Neq => compare(left?, right?, |ord| ord != Ordering::Equal),
        BinaryOp::Lt => compare(left?, right?, |ord| ord == Ordering::Less),
        BinaryOp::Gt => compare(left?, right?, |ord| ord == Ordering::Greater),
        BinaryOp::Lte => compare(left?, right?, |ord| ord != Ordering::Greater),
        BinaryOp::Gte => compare(left?, right?, |ord| ord != Ordering::Less),
        BinaryOp::Div
        | BinaryOp::Mod
        | BinaryOp::Pow
        | BinaryOp::Concat
        | BinaryOp::In
        | BinaryOp::StartsWith
        | BinaryOp::EndsWith
        | BinaryOp::Contains
        | BinaryOp::Regex => None,
    }
}

/// `AND` / `OR`, the only operators that tolerate an unknown operand: the
/// connective's decisive value ([`BinaryOp::decisive_value`]: `false` for a
/// conjunction, `true` for a disjunction) settles the result whatever the
/// other side is, a row-dependent one included. Otherwise both sides must
/// fold, under three-valued logic.
fn fold_short_circuit(op: BinaryOp, left: Option<Value>, right: Option<Value>) -> Option<Value> {
    let decisive = op.decisive_value()?;
    match (left, right) {
        (Some(Value::Bool(b)), _) | (_, Some(Value::Bool(b))) if b == decisive => {
            Some(Value::Bool(decisive))
        }
        // Neither side is decisive, so a known boolean is the non-decisive
        // one and the connective's result is the other side's.
        (Some(left), Some(right)) => three_valued(left, right, |_, _| !decisive),
        _ => None,
    }
}

fn int_arith(left: Value, right: Value, op: fn(i64, i64) -> Option<i64>) -> Option<Value> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => op(a, b).map(Value::Int),
        _ => None,
    }
}

/// Same-kind number comparison; a mixed pair or a NaN is left unknown.
fn compare(left: Value, right: Value, holds: fn(Ordering) -> bool) -> Option<Value> {
    let ordering = match (left, right) {
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(&b)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(&b),
        _ => None,
    }?;
    Some(Value::Bool(holds(ordering)))
}

fn three_valued(left: Value, right: Value, op: impl Fn(bool, bool) -> bool) -> Option<Value> {
    match (left, right) {
        (Value::Bool(a), Value::Bool(b)) => Some(Value::Bool(op(a, b))),
        (Value::Bool(_) | Value::Null, Value::Bool(_) | Value::Null) => Some(Value::Null),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use relate_core::AutoLiteralGuard;

    use super::*;

    fn binary(op: BinaryOp, left: Expr, right: Expr) -> Expr {
        Expr::Binary {
            op,
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    #[test]
    fn only_a_definite_false_is_const_false() {
        let t = || Expr::Bool(true);
        let f = || Expr::Bool(false);
        for expr in [
            f(),
            binary(BinaryOp::Eq, Expr::Int(1), Expr::Int(2)),
            binary(BinaryOp::Gte, Expr::Int(1), Expr::Int(2)),
            binary(BinaryOp::Lte, Expr::Float(2.0), Expr::Float(1.0)),
            binary(BinaryOp::And, t(), f()),
            binary(BinaryOp::And, f(), Expr::Null),
            binary(BinaryOp::And, Expr::Variable("x".into()), f()),
            binary(BinaryOp::Xor, t(), t()),
            binary(
                BinaryOp::Eq,
                binary(BinaryOp::Mul, Expr::Int(2), Expr::Int(2)),
                Expr::Int(5),
            ),
        ] {
            assert!(is_const_false(&expr), "{expr:?}");
        }
        for expr in [
            t(),
            Expr::Null,
            Expr::Variable("x".into()),
            Expr::Parameter("p".into()),
            binary(BinaryOp::Or, f(), Expr::Variable("x".into())),
            binary(BinaryOp::And, t(), Expr::Null),
            binary(BinaryOp::Eq, Expr::Int(1), Expr::Float(2.0)),
            binary(BinaryOp::Eq, Expr::Int(i64::MAX), Expr::Int(i64::MAX)),
            binary(
                BinaryOp::Eq,
                binary(BinaryOp::Add, Expr::Int(i64::MAX), Expr::Int(1)),
                Expr::Int(0),
            ),
        ] {
            assert!(!is_const_false(&expr), "{expr:?}");
        }
    }

    #[test]
    fn a_resolved_placeholder_folds_and_a_callers_parameter_does_not() {
        let params = BTreeMap::from([
            ("__AUTO_0__".to_string(), Value::Int(1)),
            ("__AUTO_1__".to_string(), Value::Int(2)),
        ]);
        let _guard = AutoLiteralGuard::install(&params);
        let placeholder = |name: &str| Expr::Parameter(name.to_string());
        assert!(is_const_false(&binary(
            BinaryOp::Eq,
            placeholder("__AUTO_0__"),
            placeholder("__AUTO_1__")
        )));
        assert!(!is_const_false(&binary(
            BinaryOp::Eq,
            placeholder("p"),
            placeholder("__AUTO_1__")
        )));
    }
}
