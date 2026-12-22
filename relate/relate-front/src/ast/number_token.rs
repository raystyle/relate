//! The number token a sign is written on. A minus written directly on a
//! number token (`-0.0`, `- 1.5`, a number auto-parameter) is part of the
//! literal, the reference's grammar; every other negation (`-(0.0)`,
//! `-z`) is a subtraction from zero ([`relate_core::negate_float`]). The
//! two agree everywhere but a float zero, where the literal is negative
//! zero and the subtraction positive zero.

use relate_parser::{Expr, ExprKind, LiteralValue, NumberKind};

/// A number token as written, with no parentheses around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NumberToken {
    Integer,
    /// A float literal and its value.
    Float(f64),
    /// A number auto-parameter extracted from a literal of this kind.
    Parameter(NumberKind),
}

/// The number token `expr` is, read without unwrapping parentheses — the
/// operand a minus sign makes a negative literal.
pub(crate) fn number_token(expr: &Expr) -> Option<NumberToken> {
    match &expr.kind {
        ExprKind::Literal(LiteralValue::Integer(_)) => Some(NumberToken::Integer),
        ExprKind::Literal(LiteralValue::Float(value)) => Some(NumberToken::Float(*value)),
        ExprKind::Parameter(name) => {
            relate_parser::auto_parameter_number_kind(name).map(NumberToken::Parameter)
        }
        _ => None,
    }
}

/// Whether a minus written on `operand` spells the negative-zero literal:
/// the one negative literal whose value the subtraction from zero would
/// change.
pub(crate) fn is_negative_zero_spelling(operand: &Expr) -> bool {
    matches!(number_token(operand), Some(NumberToken::Float(value)) if value == 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::tree::tests::return_expr_of;

    fn minus_operand(source: &str) -> Expr {
        match &return_expr_of(source).kind {
            ExprKind::Unary(unary) => unary.expr.clone(),
            other => panic!("{source}: expected a unary minus, got {other:?}"),
        }
    }

    #[test]
    fn only_a_minus_on_a_float_zero_token_spells_negative_zero() {
        for source in ["RETURN -0.0", "RETURN - 0.0", "RETURN -0.0e0"] {
            assert!(
                is_negative_zero_spelling(&minus_operand(source)),
                "{source}"
            );
        }
        for source in ["RETURN -(0.0)", "RETURN -1.5", "RETURN -0", "RETURN -x"] {
            assert!(
                !is_negative_zero_spelling(&minus_operand(source)),
                "{source}"
            );
        }
    }
}
