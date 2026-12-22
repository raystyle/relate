//! The literal-chain regroup's lowered shapes (ADR-0779): each product
//! lowers to the tree the reference's constant folding evaluates, rendered
//! compactly — a product as `(l * r)`, every other operator likewise
//! parenthesized, so the grouping is the assertion.

use super::super::test_support::last_return_items;
use super::*;

/// The first RETURN item of `query`, lowered and rendered.
fn shape(query: &str) -> String {
    let items = last_return_items(query);
    render(&items[0].expr)
}

fn render(expr: &mdb::Expr) -> String {
    match expr {
        mdb::Expr::Int(i) => i.to_string(),
        mdb::Expr::Float(f) => format!("{f:?}"),
        mdb::Expr::Variable(v) => v.to_string(),
        mdb::Expr::Parameter(p) => format!("${p}"),
        mdb::Expr::Unary { op, expr } => format!("{op:?}({})", render(expr)),
        mdb::Expr::Binary { op, left, right } => {
            let op = match op {
                mdb::BinaryOp::Mul
                | mdb::BinaryOp::Add
                | mdb::BinaryOp::Sub
                | mdb::BinaryOp::Div
                | mdb::BinaryOp::Mod
                | mdb::BinaryOp::Pow => op.as_str(),
                other => panic!("unexpected operator {other:?}"),
            };
            format!("({} {op} {})", render(left), render(right))
        }
        mdb::Expr::Function { name, args, .. } => format!(
            "{name}({})",
            args.iter().map(render).collect::<Vec<_>>().join(", ")
        ),
        other => panic!("unexpected expression {other:?}"),
    }
}

fn assert_shapes(cases: &[(&str, &str)]) {
    for (expr, expected) in cases {
        let query = format!("WITH 1 AS x, 2 AS y RETURN {expr} AS r");
        assert_eq!(shape(&query), *expected, "{expr}");
    }
}

/// A product whose right operand is a literal and whose left operand is a
/// product ending in one multiplies the two literals first — parentheses
/// or not, and through a longer chain.
#[test]
fn literal_pairs_multiply_first() {
    assert_shapes(&[
        ("x * 1.0E308 * 10", "((1e308 * 10) * x)"),
        ("(x * 1.0E308) * 10", "((1e308 * 10) * x)"),
        ("x * (1.0E308 * 10)", "(x * (1e308 * 10))"),
        ("x * 0.2 * 0.3 * 0.7", "(((0.2 * 0.3) * 0.7) * x)"),
        ("x * 2 * 0.5", "((2 * 0.5) * x)"),
        (
            "x * 9223372036854775807 * 2",
            "((9223372036854775807 * 2) * x)",
        ),
    ]);
}

/// A literal left operand moves right, so a leading or a middle literal
/// joins the chain's literal product too.
#[test]
fn a_literal_left_operand_moves_right() {
    assert_shapes(&[
        ("2 * x", "(x * 2)"),
        ("0.2 * x * 0.3", "((0.2 * 0.3) * x)"),
        ("0.3 * (0.2 * x)", "((0.2 * 0.3) * x)"),
        ("0.2 * 0.3 * x", "((0.2 * 0.3) * x)"),
        ("2 * 3", "(2 * 3)"),
    ]);
}

/// A literal-only operand of any arithmetic operator is a constant: a
/// parenthesized sum, quotient, remainder or power joins the product.
#[test]
fn literal_only_arithmetic_is_a_constant() {
    assert_shapes(&[
        ("x * (0.1 + 0.2) * 3", "(((0.1 + 0.2) * 3) * x)"),
        ("x * (2 / 10.0) * 0.3", "(((2 / 10.0) * 0.3) * x)"),
        ("x * 2 ^ 2 * 0.25", "(((2 ^ 2) * 0.25) * x)"),
        ("x * (7 % 4) * 2", "(((7 % 4) * 2) * x)"),
        ("x * (0.2 - 0.1) * 2", "(((0.2 - 0.1) * 2) * x)"),
    ]);
}

/// A minus written on the number is a negative literal; the negation of a
/// parenthesized integer constant is a constant too; the negation of a
/// parenthesized float — and a doubled minus on a float — is not.
#[test]
fn signed_literals_and_negations() {
    assert_shapes(&[
        ("x * -0.2 * 0.3", "((Minus(0.2) * 0.3) * x)"),
        ("x * 0.2 * -0.3", "((0.2 * Minus(0.3)) * x)"),
        ("x * -(2) * 0.5", "((Minus(2) * 0.5) * x)"),
        ("x * -(1 + 2) * 0.5", "((Minus((1 + 2)) * 0.5) * x)"),
        ("x * --2 * 0.5", "((Minus(Minus(2)) * 0.5) * x)"),
        ("x * +0.2 * 0.3", "((Plus(0.2) * 0.3) * x)"),
        ("x * -(0.2) * 0.3", "((x * Minus(0.2)) * 0.3)"),
        ("x * --0.2 * 0.3", "((x * Minus(Minus(0.2))) * 0.3)"),
        ("x * -(1.0 + 2) * 0.3", "((x * Minus((1.0 + 2))) * 0.3)"),
    ]);
}

/// Nothing but a number constant regroups: a variable or a caller's
/// parameter between the literals, `Infinity` and `NaN`, and the other
/// arithmetic chains keep their written order.
#[test]
fn non_constants_and_other_operators_keep_their_order() {
    assert_shapes(&[
        ("x * y * 10", "((x * y) * 10)"),
        ("x * 0.2 * y * 0.3", "(((x * 0.2) * y) * 0.3)"),
        ("x * $p * 0.3", "((x * $p) * 0.3)"),
        ("x * 10 * $p", "((x * 10) * $p)"),
        ("x * Infinity * 0.5", "((x * inf) * 0.5)"),
        ("x * NaN * 2", "((x * NaN) * 2)"),
        ("x * 10 * -(0.1)", "((x * 10) * Minus(0.1))"),
        ("x * 10 * x * 0.0", "(((x * 10) * x) * 0.0)"),
        ("x + 0.2 + 0.3", "((x + 0.2) + 0.3)"),
        ("x - 1 - 1", "((x - 1) - 1)"),
        ("x / 2 / 2", "((x / 2) / 2)"),
        ("x * 2 / 4", "((x * 2) / 4)"),
        ("x / 4 * 2", "((x / 4) * 2)"),
        ("x * 2 - 1", "((x * 2) - 1)"),
    ]);
}

/// A chain the rules rewrote re-folds (ADR-0782): the reference runs its
/// folding pass over a rewritten subtree again, and on that second pass
/// a negation over a number constant has become a literal, so it joins
/// the constant product — `x * -(0.2) * 0.3 * 2` lowers as
/// `x * (-(0.2) * (0.3 * 2))`, the grouping that answers the reference's
/// `-0.012` for `x = 0.1`.
#[test]
fn a_rewritten_chain_refolds_its_negated_constants() {
    assert_shapes(&[
        ("x * -(0.2) * 0.3 * 2", "((Minus(0.2) * (0.3 * 2)) * x)"),
        ("-(0.2) * x * 0.3 * 2", "((Minus(0.2) * (0.3 * 2)) * x)"),
        (
            "x * --0.2 * 0.3 * 2",
            "((Minus(Minus(0.2)) * (0.3 * 2)) * x)",
        ),
        (
            "x * -(0.1 + 0.1) * 0.3 * 2",
            "((Minus((0.1 + 0.1)) * (0.3 * 2)) * x)",
        ),
        ("x * -(2.0) * 0.5 * 2", "((Minus(2.0) * (0.5 * 2)) * x)"),
        ("0.3 * -(0.2) * x * 2", "(((Minus(0.2) * 0.3) * 2) * x)"),
        // The negation of an integer constant was already a constant on
        // the first pass; the re-fold changes nothing.
        ("x * -(2) * 0.5 * 2", "(((Minus(2) * 0.5) * 2) * x)"),
    ]);
}

/// A chain the rules leave alone never reaches the second pass, so its
/// negations keep the first-pass reading — and a variable between the
/// literals blocks a negation from the constant product even on the
/// re-fold, exactly as it blocks a literal.
#[test]
fn an_unrewritten_chain_keeps_its_negations_in_place() {
    assert_shapes(&[
        ("x * -(0.2) * 0.3", "((x * Minus(0.2)) * 0.3)"),
        ("x * --0.2 * 0.3", "((x * Minus(Minus(0.2))) * 0.3)"),
        ("x * -(1.0 + 2) * 0.3", "((x * Minus((1.0 + 2))) * 0.3)"),
        ("x * 0.3 * -(0.2) * 2", "(((x * 0.3) * Minus(0.2)) * 2)"),
        ("x * 10 * -(0.1)", "((x * 10) * Minus(0.1))"),
        (
            "x * -(0.2) * y * 0.3 * 2",
            "((0.3 * 2) * ((x * Minus(0.2)) * y))",
        ),
    ]);
}

/// A number auto-parameter (ADR-0503) reads as the literal it was
/// extracted from on the re-fold too, so the parameterized compile of a
/// cached template re-folds exactly as its literal statement — while a
/// string placeholder, and a caller's own parameter, are constants on
/// neither pass.
#[test]
fn the_refold_reads_auto_parameters_as_literals() {
    assert_shapes(&[
        (
            "x * -($__AUTO_FLOAT_0__) * 0.3 * 2",
            "((Minus($__AUTO_FLOAT_0__) * (0.3 * 2)) * x)",
        ),
        (
            "x * -($__AUTO_FLOAT_0__) * 0.3",
            "((x * Minus($__AUTO_FLOAT_0__)) * 0.3)",
        ),
        ("x * -($p) * 0.3 * 2", "((0.3 * 2) * (x * Minus($p)))"),
    ]);
}

/// A product nested inside another expression regroups where it stands.
#[test]
fn nested_products_regroup_in_place() {
    assert_shapes(&[
        ("toString(x * 0.2 * 0.3)", "toString(((0.2 * 0.3) * x))"),
        ("x * 0.2 * 0.3 + 1", "(((0.2 * 0.3) * x) + 1)"),
        ("x * 10 * (0.5 * y)", "((x * 10) * (y * 0.5))"),
    ]);
}

/// A number auto-parameter (ADR-0503) reads as the literal it was
/// extracted from — the parameterized compile of a cached template
/// regroups exactly as its literal statement — while a string or list
/// placeholder does not.
#[test]
fn number_auto_parameters_read_as_literals() {
    assert_shapes(&[
        (
            "x * $__AUTO_FLOAT_0__ * $__AUTO_INT_1__",
            "(($__AUTO_FLOAT_0__ * $__AUTO_INT_1__) * x)",
        ),
        (
            "$__AUTO_FLOAT_0__ * x * 0.3",
            "(($__AUTO_FLOAT_0__ * 0.3) * x)",
        ),
        (
            "x * -$__AUTO_FLOAT_0__ * 0.3",
            "((Minus($__AUTO_FLOAT_0__) * 0.3) * x)",
        ),
        (
            "x * -($__AUTO_FLOAT_0__) * 0.3",
            "((x * Minus($__AUTO_FLOAT_0__)) * 0.3)",
        ),
        (
            "x * -($__AUTO_INT_0__) * 0.3",
            "((Minus($__AUTO_INT_0__) * 0.3) * x)",
        ),
        ("x * $__AUTO_STR_0__ * 0.3", "((x * $__AUTO_STR_0__) * 0.3)"),
    ]);
}
