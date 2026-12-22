//! The number-literal chain regroup (ADR-0779): a product whose operands
//! include number constants lowers in the reference engine's regrouped
//! form, the literals multiplied together first and the non-literal
//! operand multiplied by that product — so `x * 1.0E308 * 10`
//! evaluates as `(1.0E308 * 10) * x`, the shape the reference planner's
//! constant folding hands its runtime. A literal product evaluates before
//! the other operand (the reference leaves an overflowing pair unfolded
//! and runs it first), so the regrouped product lowers with it on the
//! left.
//!
//! The rewrite is structural: it reorders the product and never folds a
//! value at lowering. A literal-only subtree evaluates to exactly the
//! value the reference folds it to (the same checked integer and IEEE
//! float arithmetic), and a subtree whose fold the reference declines
//! (integer overflow, integer division by zero) fails the same way when
//! the regrouped product evaluates it. Being value-free, the rewrite reads
//! an `INT`/`FLOAT` auto-parameter (ADR-0503) as the literal it was
//! extracted from, so a cached template's parameterized compile regroups
//! exactly as the literal statement does.
//!
//! A chain the rules rewrite is then re-folded (ADR-0782): the reference
//! runs its folding pass over a subtree it has rewritten, and on that
//! second pass a negation over a number constant — left in place by the
//! first pass as the subtraction it was rewritten to — has become a
//! literal, so it joins the constant product: `x * -(0.2) * 0.3 * 2`
//! answers the reference's `-0.012` for `x = 0.1`, where the first-pass
//! reading alone keeps the written order. A chain the rules leave alone
//! never reaches the second pass and keeps that first-pass reading.

use super::expr::{bin_op, unary_op};
use super::*;

use relate_core::{binary_operator_kind, LiteralValueKind};
use relate_parser::NumberKind;

use crate::ast::number_token::{number_token, NumberToken};

/// The fold pass a constant classification belongs to: the first pass
/// over the chain as written, or the re-fold over a chain the rules
/// rewrote (ADR-0782).
#[derive(Clone, Copy)]
enum FoldPass {
    First,
    Refolded,
}

impl FoldPass {
    /// Whether this pass folds a negation over a number constant of
    /// `kind`: the first pass folds only the negation of an integer
    /// constant (the reference rewrites a negated float to a subtraction
    /// from zero that it leaves unfolded); the re-fold folds the
    /// negation of any — that rewritten subtraction has become foldable.
    fn folds_negation(self, kind: LiteralValueKind) -> bool {
        match (self, kind) {
            (FoldPass::Refolded, _) | (FoldPass::First, LiteralValueKind::Integer) => true,
            (FoldPass::First, _) => false,
        }
    }
}

/// One product, its multiplications made explicit: the regroup reorders
/// the spine, the leaves are the parser's own subtrees, borrowed — never
/// cloned — and lowered as written.
enum Spine<'a> {
    Leaf {
        expr: &'a cl::Expr,
        constant: Option<LiteralValueKind>,
    },
    Product {
        left: Box<Spine<'a>>,
        right: Box<Spine<'a>>,
        constant: Option<LiteralValueKind>,
    },
}

impl<'a> Spine<'a> {
    /// The number constant this operand is to the reference's folding —
    /// `None` when it is not one.
    fn constant(&self) -> Option<LiteralValueKind> {
        match self {
            Spine::Leaf { constant, .. } | Spine::Product { constant, .. } => *constant,
        }
    }

    fn product(left: Spine<'a>, right: Spine<'a>) -> Spine<'a> {
        let constant = left
            .constant()
            .zip(right.constant())
            .and_then(|(l, r)| binary_operator_kind(mdb::BinaryOp::Mul.as_str(), Some(l), Some(r)));
        Spine::Product {
            left: Box::new(left),
            right: Box::new(right),
            constant,
        }
    }

    /// Put a regrouped product's literal pair on the left: the reference
    /// evaluates that pair before the other operand, so the pair's own
    /// failure (an integer overflow it declined to fold) is reported
    /// ahead of the other operand's. A constant that is a single operand
    /// has no failure to order and keeps its place.
    fn constant_first(self) -> Spine<'a> {
        match self {
            Spine::Product { left, right, .. }
                if matches!(
                    *right,
                    Spine::Product {
                        constant: Some(_),
                        ..
                    }
                ) =>
            {
                Spine::product(*right, *left)
            }
            other => other,
        }
    }

    /// A product with a constant operand, split into that constant and
    /// the other operand — the right operand checked first, the
    /// reference's rule order — or the spine itself back when it is no
    /// such product.
    fn split_constant(self) -> std::result::Result<(Spine<'a>, Spine<'a>), Spine<'a>> {
        match self {
            Spine::Product { left, right, .. } if right.constant().is_some() => Ok((*right, *left)),
            Spine::Product { left, right, .. } if left.constant().is_some() => Ok((*left, *right)),
            other => Err(other),
        }
    }

    /// The spine re-read as the second fold pass reads a rewritten chain:
    /// every operand's constant classification recomputed with the
    /// negation rule widened — a negation over any number constant is the
    /// constant it has become — and the product rules run again over each
    /// re-read product as the pass unwinds, exactly as the first pass
    /// runs over the chain as written.
    fn refolded(self) -> Spine<'a> {
        match self {
            Spine::Leaf { expr, .. } => Spine::Leaf {
                expr,
                constant: number_constant(expr, FoldPass::Refolded),
            },
            Spine::Product { left, right, .. } => regroup(left.refolded(), right.refolded()).spine,
        }
    }

    fn lower(self) -> Result<mdb::Expr> {
        match self {
            Spine::Leaf { expr, .. } => lower_expr(expr),
            Spine::Product { left, right, .. } => Ok(mdb::Expr::Binary {
                op: mdb::BinaryOp::Mul,
                left: Box::new(left.lower()?),
                right: Box::new(right.lower()?),
            }),
        }
    }
}

/// The product rules' outcome: the folded spine, and whether either rule
/// fired anywhere in the chain — the fact that triggers the reference's
/// second fold pass.
struct Folded<'a> {
    spine: Spine<'a>,
    rewritten: bool,
}

/// Lower the product `left * right` in its regrouped form, then — when
/// the rules rewrote the chain — re-fold it as the reference does.
pub(super) fn lower_product(left: &cl::Expr, right: &cl::Expr) -> Result<mdb::Expr> {
    let folded = fold_pair(spine(left), spine(right));
    let folded = if folded.rewritten {
        folded.spine.refolded()
    } else {
        folded.spine
    };
    folded.lower()
}

/// One product's fold step: regroup the two operand spines, carrying the
/// rewrite fact of either operand's own fold and of this application —
/// the step every level of the chain runs.
fn fold_pair<'a>(left: Folded<'a>, right: Folded<'a>) -> Folded<'a> {
    let folded = regroup(left.spine, right.spine);
    Folded {
        rewritten: left.rewritten || right.rewritten || folded.rewritten,
        ..folded
    }
}

/// The spine of one product operand, bottom-up: a nested product (read
/// through parentheses — the reference's tree carries none) regroups
/// before its parent looks at it, and a rule firing inside it marks the
/// whole chain rewritten.
fn spine(expr: &cl::Expr) -> Folded<'_> {
    let expr = unparen(expr);
    match &expr.kind {
        cl::ExprKind::Binary(b) if matches!(bin_op(b.op), Ok(mdb::BinaryOp::Mul)) => {
            fold_pair(spine(&b.left), spine(&b.right))
        }
        _ => Folded {
            spine: Spine::Leaf {
                expr,
                constant: number_constant(expr, FoldPass::First),
            },
            rewritten: false,
        },
    }
}

/// The reference's product rules, in its order: a product of two
/// constants is a constant (folded); a constant left operand moves right;
/// a constant right operand of a product whose own operand is a constant
/// multiplies with that constant first, the product's other operand
/// moving out — and the result regroups again, so a longer chain
/// collapses to one constant product on the right. A rule firing at any
/// arm marks the chain rewritten; the recursion inside a fired arm has
/// already rewritten it, so its own flag folds into the `true`.
fn regroup<'a>(left: Spine<'a>, right: Spine<'a>) -> Folded<'a> {
    match (left.constant(), right.constant()) {
        (Some(_), Some(_)) | (None, None) => Folded {
            spine: Spine::product(left, right),
            rewritten: false,
        },
        (Some(_), None) => Folded {
            spine: regroup(right, left).spine.constant_first(),
            rewritten: true,
        },
        (None, Some(_)) => match left.split_constant() {
            Ok((constant, other)) => Folded {
                spine: regroup(regroup(constant, right).spine, other).spine,
                rewritten: true,
            },
            Err(left) => Folded {
                spine: Spine::product(left, right),
                rewritten: false,
            },
        },
    }
}

/// Whether `expr` is a number constant to the reference's folding, and of
/// which kind — the one classifier behind both passes. First pass: a
/// number literal — `Infinity` and `NaN` are not — or an auto-parameter
/// extracted from one; a negative literal (the minus written directly on
/// the number); a unary plus over a constant; the negation of an integer
/// constant; and an arithmetic operator over two constants. The negation
/// of a parenthesized float constant is not one: the reference rewrites
/// it to a subtraction from zero that its first pass leaves unfolded.
/// Re-folded pass: that rewritten subtraction has become foldable, so a
/// negation over any number constant is the constant it folds to.
fn number_constant(expr: &cl::Expr, pass: FoldPass) -> Option<LiteralValueKind> {
    match &unparen(expr).kind {
        cl::ExprKind::Unary(u) => match unary_op(u.op).ok()? {
            mdb::UnaryOp::Minus => signed_number(&u.expr).or_else(|| {
                let kind = number_constant(&u.expr, pass)?;
                pass.folds_negation(kind).then_some(kind)
            }),
            mdb::UnaryOp::Plus => number_constant(&u.expr, pass),
            mdb::UnaryOp::Not | mdb::UnaryOp::IsNull | mdb::UnaryOp::IsNotNull => None,
        },
        // The engine's one operator-kind table decides the folded
        // constant's kind; a non-arithmetic operator over two constants
        // (a connective) is no number.
        cl::ExprKind::Binary(b) => binary_operator_kind(
            b.op,
            Some(number_constant(&b.left, pass)?),
            Some(number_constant(&b.right, pass)?),
        )
        .filter(|kind| kind.is_numeric()),
        _ => signed_number(unparen(expr)),
    }
}

/// The constant kind of a number token as written
/// ([`number_token`]) — the operand a minus sign makes a negative
/// literal. `Infinity` and `NaN` are no number literal.
fn signed_number(expr: &cl::Expr) -> Option<LiteralValueKind> {
    match number_token(expr)? {
        NumberToken::Integer | NumberToken::Parameter(NumberKind::Integer) => {
            Some(LiteralValueKind::Integer)
        }
        NumberToken::Float(value) => value.is_finite().then_some(LiteralValueKind::Float),
        NumberToken::Parameter(NumberKind::Float) => Some(LiteralValueKind::Float),
    }
}

#[cfg(test)]
#[path = "literal_chain_tests.rs"]
mod tests;
