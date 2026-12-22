//! The boolean-position vocabulary of the AST layer: which operator
//! spellings read a boolean, which slots an expression node carries as
//! boolean positions, and the one enumeration
//! ([`for_each_boolean_slot`]) both boolean-position passes — the front
//! battery's expression visitor ([`crate::validate::static_types`]) and
//! the scope-ordered pass ([`crate::validate::boolean_scope`]) — read,
//! so the structural boolean positions cannot drift between them. Its
//! own module beside the walkers: the walker file's density is the
//! reason the vocabulary moved out (the one-file-one-concern shape the
//! code-size rule keeps). The clause-carried predicate slots (a `WHERE`
//! root, a pattern element's, a conditional branch's `WHEN`) are the
//! clause walkers' own, never this enumeration's.

use relate_error::EngineError;
use relate_parser::{Expr, ExprKind};

/// The boolean-operator vocabulary: the binary logical operators and the
/// unary `NOT`. One table, so the predicate-position rule, the WHERE
/// walk, the projection prune, the static-operand check and the pattern
/// rules all agree on which operator spellings read a boolean.
pub(crate) fn is_boolean_operator(op: &str) -> bool {
    matches!(op, "NOT" | "AND" | "OR" | "XOR")
}

/// One boolean position an expression node carries, by the rule its slot
/// reads: a boolean operator's *operand* answers the operand contract
/// alone, while the expression-local *predicate* slots — a quantifier's
/// or comprehension's inner `WHERE`, a `CASE WHEN` condition, the
/// `allReduce()` predicate — are predicate roots, with the literal
/// carve-out every predicate root carries.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BooleanSlot {
    /// A boolean operator's operand.
    Operand,
    /// A predicate root nested inside the expression.
    Predicate,
}

/// Every boolean slot one expression node carries, stated once: a
/// boolean operator's operands, a quantifier's, a list/map/pattern
/// comprehension's inner `WHERE`, each `CASE WHEN` condition, and the
/// `allReduce()` predicate.
pub(crate) fn for_each_boolean_slot(
    expr: &Expr,
    visit: &mut impl FnMut(&Expr, BooleanSlot) -> Result<(), EngineError>,
) -> Result<(), EngineError> {
    match &expr.kind {
        ExprKind::Unary(unary) if is_boolean_operator(unary.op) => {
            visit(&unary.expr, BooleanSlot::Operand)?
        }
        ExprKind::Binary(binary) if is_boolean_operator(binary.op) => {
            visit(&binary.left, BooleanSlot::Operand)?;
            visit(&binary.right, BooleanSlot::Operand)?;
        }
        ExprKind::Quantifier(quantifier) => {
            if let Some(predicate) = &quantifier.predicate {
                visit(predicate, BooleanSlot::Predicate)?;
            }
        }
        ExprKind::ListComprehension(comprehension) => {
            if let Some(where_expr) = &comprehension.where_expr {
                visit(where_expr, BooleanSlot::Predicate)?;
            }
        }
        ExprKind::MapComprehension(comprehension) => {
            if let Some(where_expr) = &comprehension.where_expr {
                visit(where_expr, BooleanSlot::Predicate)?;
            }
        }
        // A pattern comprehension's inner `WHERE` (probed 2026.10.2:
        // `[(n)-->(m) WHERE size('a') | m]` is `… but was Integer`).
        ExprKind::PatternComprehension(comprehension) => {
            if let Some(where_expr) = &comprehension.where_expr {
                visit(where_expr, BooleanSlot::Predicate)?;
            }
        }
        // The searched form's stored model carries only conditions (the
        // simple form's test operand lowers into each WHEN's equality
        // comparison at parse time).
        ExprKind::Case(case) => {
            for when in &case.whens {
                visit(&when.condition, BooleanSlot::Predicate)?;
            }
        }
        ExprKind::AllReduce(reduce) => visit(&reduce.predicate, BooleanSlot::Predicate)?,
        _ => {}
    }
    Ok(())
}
