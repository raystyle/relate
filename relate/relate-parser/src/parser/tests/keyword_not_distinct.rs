//! ADR-1005: `DISTINCT` without a return item following, and `NOT` without
//! an operand following, are variables; `RETURN DISTINCT 1` and `RETURN NOT 1`
//! keep their modifier and operator meanings respectively.

use super::*;
use crate::ast::{Expr, ExprKind};

fn assert_return_variable(query: &str, expected_var: &str) {
    let stmt = parse_ok(query);
    assert_eq!(
        return_expr(&stmt),
        &Expr::unspanned(ExprKind::Variable(expected_var.into())),
        "{query:?}"
    );
}

fn assert_function_arg_variable(query: &str, expected_fn: &str, expected_arg: &str) {
    let stmt = parse_ok(query);
    match &return_expr(&stmt).kind {
        ExprKind::FunctionCall(f) => {
            assert_eq!(f.name, expected_fn, "{query:?}: function name");
            assert_eq!(
                f.args,
                vec![Expr::unspanned(ExprKind::Variable(expected_arg.into()))],
                "{query:?}: argument"
            );
        }
        other => panic!("{query:?}: expected function call, got {other:?}"),
    }
}

fn assert_binary_left_variable(query: &str, expected_op: &str, expected_var: &str) {
    let stmt = parse_ok(query);
    match &return_expr(&stmt).kind {
        ExprKind::Binary(b) => {
            assert_eq!(b.op, expected_op, "{query:?}: binary operator");
            assert_eq!(
                b.left,
                Expr::unspanned(ExprKind::Variable(expected_var.into())),
                "{query:?}: left operand"
            );
        }
        other => panic!("{query:?}: expected binary expression, got {other:?}"),
    }
}

fn assert_comparison_left_variable(query: &str, expected_var: &str) {
    let stmt = parse_ok(query);
    match &return_expr(&stmt).kind {
        ExprKind::Comparison(c) => {
            assert_eq!(
                c.left,
                Expr::unspanned(ExprKind::Variable(expected_var.into())),
                "{query:?}: comparison left operand"
            );
        }
        other => panic!("{query:?}: expected comparison, got {other:?}"),
    }
}

#[test]
fn explain_queries_with_not_and_distinct_variables_parse() {
    assert!(parse("EXPLAIN MATCH (NOT) RETURN NOT").is_ok());
    assert!(parse("EXPLAIN MATCH (DISTINCT) RETURN DISTINCT").is_ok());
}

#[test]
fn bare_return_and_with_read_not_and_distinct_as_variables() {
    assert_return_variable("WITH 1 AS `NOT` RETURN NOT", "NOT");
    assert_return_variable("WITH 1 AS `DISTINCT` RETURN DISTINCT", "DISTINCT");

    assert!(parse("WITH 1 AS `NOT` WITH NOT RETURN 1").is_ok());
    assert!(parse("WITH 1 AS `DISTINCT` WITH DISTINCT RETURN 1").is_ok());
    assert!(parse("WITH 1 AS `NOT`, 2 AS x WITH x, NOT RETURN 1").is_ok());
}

#[test]
fn not_and_distinct_in_expression_operands() {
    // Function / aggregate args
    assert_function_arg_variable("WITH 1 AS `NOT` RETURN abs(NOT)", "abs", "NOT");
    assert_function_arg_variable("WITH 1 AS `NOT` RETURN count(NOT)", "count", "NOT");

    // Comparisons
    assert_comparison_left_variable("WITH 1 AS `NOT` RETURN NOT < 2", "NOT");
    assert_comparison_left_variable("WITH 1 AS `DISTINCT` RETURN DISTINCT < 2", "DISTINCT");

    // Binary arithmetic
    assert_binary_left_variable("WITH 1 AS `NOT` RETURN NOT * 2", "*", "NOT");

    // WHERE and ORDER BY
    assert!(parse("WITH 1 AS `NOT` WHERE NOT = 1 RETURN 1").is_ok());
    assert!(parse("WITH 1 AS `NOT` RETURN 1 AS x ORDER BY NOT").is_ok());

    // Property base and list element
    assert!(parse("WITH {p: 1} AS `NOT` RETURN NOT.p").is_ok());
    assert!(parse("WITH {p: 1} AS `DISTINCT` RETURN DISTINCT.p").is_ok());
    assert!(parse("WITH 1 AS `NOT` RETURN [NOT, 2]").is_ok());

    // Parentheses
    let paren = parse_ok("WITH 1 AS `NOT` RETURN (NOT)");
    assert_eq!(
        return_expr(&paren),
        &Expr::unspanned(ExprKind::Paren(Box::new(Expr::unspanned(
            ExprKind::Variable("NOT".into())
        ))))
    );
}

#[test]
fn not_chained_negation_reads_inner_as_variable() {
    let stmt = parse_ok("WITH true AS `NOT` RETURN NOT NOT");
    match &return_expr(&stmt).kind {
        ExprKind::Unary(u) => {
            assert_eq!(u.op, "NOT");
            assert_eq!(u.expr, Expr::unspanned(ExprKind::Variable("NOT".into())));
        }
        other => panic!("expected NOT NOT, got {other:?}"),
    }
}

#[test]
fn distinct_and_not_keep_modifier_and_operator_meanings() {
    // RETURN DISTINCT * and RETURN DISTINCT 1 keep modifier
    assert!(return_clause(&parse_ok("RETURN DISTINCT *")).distinct);
    assert!(return_clause(&parse_ok("RETURN DISTINCT 1")).distinct);

    // RETURN DISTINCT + 1 parses as distinct modifier + unary plus 1
    let dist_plus = parse_ok("RETURN DISTINCT + 1");
    assert!(return_clause(&dist_plus).distinct);

    // Following keyword variables are operands or items, not operators/modifiers
    let not_end = parse_ok("WITH 1 AS `end` RETURN NOT end");
    assert!(matches!(&return_expr(&not_end).kind, ExprKind::Unary(u) if u.op == "NOT"));

    let distinct_end = parse_ok("WITH 1 AS `end` RETURN DISTINCT end");
    assert!(return_clause(&distinct_end).distinct);

    let all_end = parse_ok("WITH 1 AS `end` RETURN ALL end");
    assert!(!return_clause(&all_end).distinct);

    // Double-modifiers stay syntax errors
    assert!(parse("RETURN DISTINCT DISTINCT").is_err());
    assert!(parse("RETURN ALL DISTINCT").is_err());

    // Syntax error pins remain
    assert!(parse("RETURN NOT + 1").is_err());
    assert!(parse("RETURN count(distinct)").is_err());
}
