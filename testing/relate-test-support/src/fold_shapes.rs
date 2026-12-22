//! The fold-shape builders both the facade's plan-node suite and the
//! executor's candidate-funnel suite build their subjects from (LABS-1083):
//! the disjunction fold's plain-`Or` node, its `Or` expression, the
//! `And`-spine-beside-base shape, and the `var.prop <op> bound` WHERE
//! conjunct, spelled once.

use relate_ir::{BinaryOp, Expr, LabelExpr, NodePattern};
use relate_names::SmallName;

/// The plain-label leaves for `names` — the one `&str` → `LabelExpr::Label`
/// mapping both expression builders below read.
fn labels(names: &[&str]) -> Vec<LabelExpr> {
    names
        .iter()
        .map(|l| LabelExpr::Label((*l).into()))
        .collect()
}

/// The plain `Or` over the disjunct labels — the expression half of
/// [`or_node`], spelled beside it so the pattern builder and every
/// call site that needs the expression alone (`And([C, Or([A, B])])`
/// beside a base) read one construction.
pub fn or_expr(disjuncts: &[&str]) -> LabelExpr {
    LabelExpr::Or(labels(disjuncts))
}

/// The disjunction fold's plain-`Or` node shape: no conjunction labels, the
/// `Or` in the label expression, what `MATCH (p) WHERE p:Model OR p:Source`
/// carries after the rewrite — built on the type's own zero-shape
/// constructor so the kit spells only what differs.
pub fn or_node(variable: Option<&str>, disjuncts: &[&str]) -> NodePattern {
    NodePattern {
        variable: variable.map(SmallName::from_name),
        label_expr: Some(or_expr(disjuncts)),
        ..NodePattern::anonymous()
    }
}

/// The `And`-spine-beside-base shape: the pattern's own conjunction
/// `base` carried beside one residual arm — `And([C, Or([A, B])])`
/// (`MATCH (p:C) WHERE p:A OR p:B` after the rewrite) or
/// `And([Cell, Not(Symbol)])` (`(n:Cell&!Symbol)` after the lowering's
/// positive-base derivation) — the one builder the executor's candidate
/// suite and the facade's plan-node fixtures spell the shape from.
pub fn and_beside(base: &[&str], beside: LabelExpr) -> LabelExpr {
    let mut arms = labels(base);
    arms.push(beside);
    LabelExpr::And(arms)
}

/// `var.prop <op> bound` as a WHERE conjunct `Expr`.
pub fn comparison(var: &str, prop: &str, op: BinaryOp, bound: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(Expr::property(
            Expr::Variable(SmallName::from_name(var)),
            SmallName::from_name(prop),
        )),
        right: Box::new(bound),
    }
}
