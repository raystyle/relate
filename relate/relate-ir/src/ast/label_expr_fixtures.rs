//! The `LabelExpr` leaf fixtures this crate's two label suites build
//! their subjects from: the plain-`Label` constructor and the dynamic
//! leaf — spelled once, so `label_expr`'s own suite and the pattern
//! suite (`pattern_test`) cannot drift apart. The
//! `body_descent_fixtures` precedent, scoped to this crate's own
//! tests: never in a shipped build.

use super::label_expr::DynamicLabelQuantifier;
use super::{Expr, LabelExpr, SmallName};

/// A plain `Label` leaf — the operand every static shape builds from.
pub fn label(name: &str) -> LabelExpr {
    LabelExpr::Label(SmallName::from_name(name))
}

/// The dynamic leaf both suites decline — `n.$lbl`, the default
/// quantifier.
pub fn dynamic() -> LabelExpr {
    LabelExpr::Dynamic {
        expr: Box::new(Expr::Variable(SmallName::from_name("lbl"))),
        quantifier: DynamicLabelQuantifier::Default,
    }
}
