//! The simple CASE's test operand: a stable read is repeated in each `WHEN`
//! predicate, any other operand is held once and read through the
//! placeholder (`parser/case.rs`).

use super::*;

/// A stable simple-CASE operand (a variable, a property read, a literal, a
/// parameter) is repeated in each predicate; the model holds no separate
/// operand.
#[test]
fn simple_case_stable_operand_is_repeated_in_each_predicate() {
    for operand in ["n", "n.type", "1", "'a'", "$p", "(n.type)"] {
        let stmt = parse(&format!("RETURN CASE {operand} WHEN < 2 THEN 1 ELSE 2 END")).unwrap();
        let Clause::Return(r) = &stmt.clauses[0] else {
            panic!("expected return");
        };
        let ExprKind::Case(c) = &r.items[0].expr.kind else {
            panic!("expected case");
        };
        assert!(c.operand.is_none(), "{operand}");
        let ExprKind::Comparison(cmp) = &c.whens[0].condition.kind else {
            panic!("expected comparison for {operand}");
        };
        assert!(!matches!(cmp.left.kind, ExprKind::CaseOperand), "{operand}");
    }
}

/// How many [`Expr::CaseOperand`] placeholders `expr` holds, itself included.
fn count_case_operands(expr: &Expr) -> usize {
    let mut n = usize::from(matches!(expr.kind, ExprKind::CaseOperand));
    let _ = expr.try_for_each_edge(|edge| {
        if let ExprEdge::Expr(child) = edge {
            n += count_case_operands(child);
        }
        Ok::<(), ()>(())
    });
    n
}

/// Any other simple-CASE operand is held once and the predicates read it
/// through the placeholder, so it evaluates once per CASE evaluation.
#[test]
fn simple_case_unstable_operand_is_held_once() {
    for operand in [
        "rand()",
        "n.a + 1",
        "n[$k]",
        "head([1, 2])",
        "[x IN [1] | x]",
        "COUNT { (m) }",
    ] {
        let stmt = parse(&format!(
            "RETURN CASE {operand} WHEN < 2 THEN 1 WHEN IN [3] THEN 2 WHEN IS NULL THEN 3 \
             WHEN 4, 5 THEN 4 ELSE 5 END"
        ))
        .unwrap();
        let Clause::Return(r) = &stmt.clauses[0] else {
            panic!("expected return");
        };
        let ExprKind::Case(c) = &r.items[0].expr.kind else {
            panic!("expected case");
        };
        assert!(c.operand.is_some(), "{operand}");
        assert_eq!(c.whens.len(), 4, "{operand}");
        let placeholders: usize = c
            .whens
            .iter()
            .map(|when| count_case_operands(&when.condition))
            .sum();
        // `< 2`, `IN [3]`, `IS NULL` and the two-element list's two equalities.
        assert_eq!(placeholders, 5, "{operand}");
    }
}

/// The searched form has no operand.
#[test]
fn searched_case_has_no_operand() {
    let stmt = parse("RETURN CASE WHEN rand() < 0.5 THEN 1 ELSE 2 END").unwrap();
    let Clause::Return(r) = &stmt.clauses[0] else {
        panic!("expected return");
    };
    let ExprKind::Case(c) = &r.items[0].expr.kind else {
        panic!("expected case");
    };
    assert!(c.operand.is_none());
}
