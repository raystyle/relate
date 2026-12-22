//! A keyword-spelled variable as a simple-CASE test operand (ADR-0191,
//! ADR-0792): `CASE limit WHEN …` and its `skip`/`order` kin.

use super::*;

/// The final RETURN's first item as a simple-CASE `ExprKind::Case`.
fn case_return(cypher: &str) -> crate::ast::CaseExpr {
    match &return_expr(&parse_ok(cypher)).kind {
        ExprKind::Case(c) => (**c).clone(),
        other => panic!("expected case, got {other:?}"),
    }
}

/// A keyword-spelled variable is a simple-CASE test operand (ADR-0191):
/// `CASE limit WHEN …`, `skip` and `order` included, each lowered to an
/// equality on that variable; a member access and an infix operator after
/// the name keep the operand reading too.
#[test]
fn a_keyword_spelled_variable_is_a_simple_case_operand() {
    for name in ["limit", "skip", "order", "LIMIT", "count"] {
        let c = case_return(&format!(
            "WITH 1 AS {name} RETURN CASE {name} WHEN 0 THEN 0 ELSE 1 END AS x"
        ));
        assert_eq!(c.whens.len(), 1, "{name}");
        let cmp = when_condition(&c, 0);
        assert_eq!(cmp.op, "=", "{name}");
        assert!(
            matches!(&cmp.left.kind, ExprKind::Variable(v) if v == name),
            "{name}: {:?}",
            cmp.left
        );
    }
    for operand in ["limit.k", "skip > 1", "order = 1"] {
        let c = case_return(&format!(
            "RETURN CASE {operand} WHEN 0 THEN 0 ELSE 1 END AS x"
        ));
        assert_eq!(c.whens.len(), 1, "{operand}");
    }
}

/// The keyword reading survives where the name is not a CASE operand:
/// `case` as a variable followed by a clause keyword is still the clause.
#[test]
fn a_case_variable_before_a_paging_keyword_keeps_the_clause_reading() {
    for tail in ["LIMIT 1", "SKIP 1", "ORDER BY case"] {
        let stmt = parse_ok(&format!("WITH 1 AS case RETURN case {tail}"));
        assert!(
            matches!(&return_expr(&stmt).kind, ExprKind::Variable(v) if v == "case"),
            "{tail}"
        );
    }
}
