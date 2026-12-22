// ADR-0800, ADR-0867: every expression the expression parser builds carries a
// span that ends at its last token and starts at its anchor — the operator of
// an infix, postfix or property node, else its first token; a synthesized node carries none; and
// equality ignores the range.

use super::*;
use crate::lexer::tokenize;
use relate_model::Span;

/// The source text `expr`'s span covers: panics when the node is
/// unspanned, so a missing span fails the test naming the node.
fn text<'s>(src: &'s str, expr: &Expr) -> &'s str {
    let span = expr
        .span
        .unwrap_or_else(|| panic!("no span on {:?} in {src:?}", expr.kind));
    &src[span.start() as usize..span.end() as usize]
}

/// The binary expression behind `expr` (a `Binary` node).
fn binary(expr: &Expr) -> &BinaryExpr {
    match &expr.kind {
        ExprKind::Binary(b) => b,
        other => panic!("expected a binary node, got {other:?}"),
    }
}

#[test]
fn a_binary_node_is_anchored_at_its_operator() {
    let src = "RETURN 1 + 2";
    let stmt = parse_ok(src);
    let e = return_expr(&stmt);
    assert_eq!(text(src, e), "+ 2");
    let b = binary(e);
    assert_eq!(text(src, &b.left), "1");
    assert_eq!(text(src, &b.right), "2");
}

#[test]
fn precedence_levels_nest_their_spans() {
    let src = "RETURN 1 + 2 * 3 ^ 4";
    let stmt = parse_ok(src);
    let sum = binary(return_expr(&stmt));
    assert_eq!(text(src, return_expr(&stmt)), "+ 2 * 3 ^ 4");
    assert_eq!(text(src, &sum.right), "* 3 ^ 4");
    let product = binary(&sum.right);
    assert_eq!(text(src, &product.right), "^ 4");
}

#[test]
fn a_regex_comparison_in_a_where_spans_both_operands() {
    let src = "MATCH (a) WHERE a.age =~ 13 RETURN a";
    let stmt = parse_ok(src);
    let w = match_clause(&stmt).where_expr.as_ref().expect("WHERE");
    assert_eq!(text(src, w), "=~ 13");
    let ExprKind::Comparison(c) = &w.kind else {
        panic!("expected a comparison, got {:?}", w.kind);
    };
    assert_eq!(text(src, &c.left), ".age");
    assert_eq!(text(src, &c.right), "13");
}

#[test]
fn a_comparison_chain_spans_the_whole_chain_and_each_link() {
    let src = "RETURN 1 < x <= 3";
    let stmt = parse_ok(src);
    let e = return_expr(&stmt);
    assert_eq!(text(src, e), "< x <= 3");
    let conjunction = binary(e);
    assert_eq!(text(src, &conjunction.left), "< x");
    assert_eq!(text(src, &conjunction.right), "<= 3");
}

#[test]
fn nested_parentheses_span_their_parens() {
    let src = "RETURN ((1 + 2) * 3)";
    let stmt = parse_ok(src);
    let outer = return_expr(&stmt);
    assert_eq!(text(src, outer), "* 3)");
    let ExprKind::Paren(inner) = &outer.kind else {
        panic!("expected a paren, got {:?}", outer.kind);
    };
    assert_eq!(text(src, inner), "* 3");
    let product = binary(inner);
    assert_eq!(text(src, &product.left), "+ 2)");
    let ExprKind::Paren(sum) = &product.left.kind else {
        panic!("expected a paren");
    };
    assert_eq!(text(src, sum), "+ 2");
}

#[test]
fn multibyte_text_before_the_expression_keeps_byte_offsets_exact() {
    let src = "RETURN 'héllo wörld' AS s, 日本 + 'ß' AS t";
    let stmt = parse_ok(src);
    let Some(Clause::Return(rc)) = stmt.clauses.last() else {
        panic!("expected RETURN");
    };
    assert_eq!(text(src, &rc.items[0].expr), "'héllo wörld'");
    let second = &rc.items[1].expr;
    assert_eq!(text(src, second), "+ 'ß'");
    assert_eq!(text(src, &binary(second).left), "日本");
    assert_eq!(text(src, &binary(second).right), "'ß'");
}

#[test]
fn multi_line_input_spans_cross_lines() {
    let src = "MATCH (n)\nWHERE n.a = 1\n  AND n.b\n    > 2\nRETURN\n  n.a +\n  n.b AS s";
    let stmt = parse_ok(src);
    let w = match_clause(&stmt).where_expr.as_ref().expect("WHERE");
    assert_eq!(text(src, w), "AND n.b\n    > 2");
    assert_eq!(text(src, &binary(w).right), "> 2");
    assert_eq!(text(src, return_expr(&stmt)), "+\n  n.b");
}

#[test]
fn a_postfix_chain_spans_from_its_base() {
    let src = "RETURN a.b[0].c AS x";
    let stmt = parse_ok(src);
    let e = return_expr(&stmt);
    assert_eq!(text(src, e), ".c");
    let ExprKind::Property(p) = &e.kind else {
        panic!("expected a property, got {:?}", e.kind);
    };
    assert_eq!(text(src, &p.expr), "[0]");
    let ExprKind::Subscript(s) = &p.expr.kind else {
        panic!("expected a subscript");
    };
    assert_eq!(text(src, &s.expr), ".b");
    let SubscriptKind::Index(index) = &s.kind else {
        panic!("expected index subscript");
    };
    assert_eq!(text(src, index), "0");
}

#[test]
fn calls_lists_unary_and_special_forms_span_their_source() {
    for (src, want) in [
        ("RETURN toString(1 + 2) AS x", "toString(1 + 2)"),
        ("RETURN db.ns.f(1, 2) AS x", "db.ns.f(1, 2)"),
        ("RETURN count(*) AS x", "count(*)"),
        ("RETURN count(DISTINCT n) AS x", "count(DISTINCT n)"),
        ("RETURN [1, 2, 3] AS x", "[1, 2, 3]"),
        ("RETURN [] AS x", "[]"),
        ("RETURN {a: 1, b: 2} AS x", "{a: 1, b: 2}"),
        (
            "RETURN [x IN [1, 2] WHERE x > 1 | x * 2] AS r",
            "[x IN [1, 2] WHERE x > 1 | x * 2]",
        ),
        ("RETURN NOT a AND b AS x", "AND b"),
        ("RETURN - 5 AS x", "- 5"),
        ("RETURN -9223372036854775808 AS x", "-9223372036854775808"),
        (
            "RETURN CASE WHEN a THEN 1 ELSE 2 END AS x",
            "CASE WHEN a THEN 1 ELSE 2 END",
        ),
        ("RETURN a IS NULL AS x", "IS NULL"),
        ("RETURN a IN [1] AS x", "IN [1]"),
        ("RETURN a STARTS WITH 'x' AS x", "STARTS WITH 'x'"),
        ("RETURN trim(BOTH ' ' FROM s) AS x", "trim(BOTH ' ' FROM s)"),
        (
            "RETURN reduce(s = 0, v IN [1] | s + v) AS x",
            "reduce(s = 0, v IN [1] | s + v)",
        ),
        (
            "RETURN any(v IN [1] WHERE v > 0) AS x",
            "any(v IN [1] WHERE v > 0)",
        ),
        ("RETURN n {.p, q: 1} AS x", "n {.p, q: 1}"),
        ("RETURN $param AS x", "$param"),
        ("RETURN COUNT { (a)-->(b) } AS x", "COUNT { (a)-->(b) }"),
        ("RETURN EXISTS { (a)-->(b) } AS x", "EXISTS { (a)-->(b) }"),
    ] {
        let stmt = parse_ok(src);
        // The aggregation-style query above has no scope check at parse
        // time, so the first RETURN item is the expression under test.
        assert_eq!(text(src, return_expr(&stmt)), want, "{src}");
    }
}

#[test]
fn a_simple_case_when_predicate_is_unspanned_but_its_parts_keep_their_spans() {
    let src = "RETURN CASE x WHEN 1 THEN 'a' ELSE 'b' END AS y";
    let stmt = parse_ok(src);
    let e = return_expr(&stmt);
    assert_eq!(text(src, e), "CASE x WHEN 1 THEN 'a' ELSE 'b' END");
    let ExprKind::Case(c) = &e.kind else {
        panic!("expected CASE");
    };
    // `x = 1` is desugared over a non-adjacent operand: no source text.
    assert!(c.whens[0].condition.span.is_none());
    assert_eq!(text(src, &c.whens[0].result), "'a'");
}

#[test]
fn equality_ignores_spans() {
    let a = parse_ok("RETURN 1");
    let b = parse_ok("RETURN  1");
    let (ea, eb) = (return_expr(&a), return_expr(&b));
    assert_ne!(ea.span, eb.span, "the two parses place `1` differently");
    assert_eq!(ea, eb);
    assert_eq!(a, b, "whole statements compare equal too");
    // A synthesized node equals a parsed one of the same shape.
    assert_eq!(
        *ea,
        Expr::unspanned(ExprKind::Literal(LiteralValue::Integer(1)))
    );
    assert_eq!(
        Expr::new(
            ExprKind::Literal(LiteralValue::Integer(1)),
            Some(Span::new(3, 4))
        ),
        Expr::unspanned(ExprKind::Literal(LiteralValue::Integer(1)))
    );
    // Equality still distinguishes kinds.
    assert_ne!(*ea, *return_expr(&parse_ok("RETURN 2")));
}

#[test]
fn an_interpolation_embed_is_unspanned() {
    // The embed is lexed apart from the statement, so its offsets are not
    // statement positions: its nodes carry no span rather than a wrong one.
    let stmt = parse_ok("RETURN s'a{1 + 2}b'");
    let parts = match &return_expr(&stmt).kind {
        ExprKind::StringInterp(parts) => parts,
        other => panic!("expected an interpolated string, got {other:?}"),
    };
    let embed = parts
        .iter()
        .find_map(|p| match p {
            InterpPart::Interp(e) => Some(e),
            InterpPart::Text(_) => None,
        })
        .expect("an embed");
    assert!(embed.span.is_none());
    assert!(return_expr(&stmt).span.is_some());
}

#[test]
fn tokens_carry_their_byte_ranges() {
    let src = "RETURN 'é' + x\n, ø";
    for t in tokenize(src) {
        if t.ty == TokenType::EOF {
            continue;
        }
        let slice = &src[t.offset as usize..t.end as usize];
        match t.ty {
            TokenType::String => assert_eq!(slice, "'é'"),
            TokenType::Identifier => {
                assert!(slice == "x" || slice == "ø", "identifier slice {slice:?}")
            }
            TokenType::Plus => assert_eq!(slice, "+"),
            TokenType::Comma => assert_eq!(slice, ","),
            TokenType::RETURN => assert_eq!(slice, "RETURN"),
            other => panic!("unexpected token {other:?} over {slice:?}"),
        }
    }
}

#[test]
fn token_ranges_never_overlap_and_ascend() {
    for src in [
        "MATCH (a)-[r:T*1..2]->(b) WHERE a.x <> 1.5e3 RETURN a, 0x1F, 'it''s', `b c` // c\n",
        "RETURN s'a{1}b', \"é\" /* block */ + $p",
        "UNWIND [1,2] AS x RETURN x::INTEGER, x IS NOT NULL",
    ] {
        let mut prev_end = 0;
        for t in tokenize(src) {
            if t.ty == TokenType::EOF {
                continue;
            }
            assert!(
                t.offset >= prev_end,
                "{src:?}: {t:?} starts before {prev_end}"
            );
            assert!(t.end >= t.offset, "{src:?}: {t:?} ends before it starts");
            prev_end = t.end;
        }
    }
}

/// Every spanned child ends inside its spanned parent, over the expression
/// edges of a corpus of expression shapes (a start may precede the parent's
/// anchor: the parent is anchored at its operator).
#[test]
fn child_spans_nest_inside_their_parents() {
    fn check(src: &str, parent: &Expr) {
        parent
            .try_for_each_edge(|edge| {
                if let ExprEdge::Expr(child) = edge {
                    if let (Some(p), Some(c)) = (parent.span, child.span) {
                        assert!(
                            c.end() <= p.end(),
                            "{src:?}: {:?} {c:?} escapes its parent {:?} {p:?}",
                            child.kind,
                            parent.kind
                        );
                    }
                    check(src, child);
                }
                Ok::<(), ()>(())
            })
            .expect("infallible sink");
    }
    for src in [
        "RETURN 1 + 2 * (3 - 4) ^ 5 AS x",
        "RETURN a.b[0].c = $p AND NOT d IS NULL OR e IN [1, 2] AS x",
        "RETURN CASE x WHEN 1 THEN 'a' WHEN 2 THEN 'b' ELSE 'c' END AS y",
        "RETURN [x IN range(1, 3) WHERE x > 1 | x * 2] AS y, {a: [1, {b: 2}]} AS z",
        "RETURN reduce(s = 0, v IN [1, 2] | s + v) AS y, trim(' ' FROM 'a') AS t",
        "RETURN n {.p, q: 1 + 2} AS m, all(v IN [1] WHERE v > 0) AS q",
        "RETURN 1 < 2 < 3 AS chain, 'a' STARTS WITH 'b' AS s, a:Label AS l",
    ] {
        let stmt = parse_ok(src);
        let Some(Clause::Return(rc)) = stmt.clauses.last() else {
            panic!("expected RETURN");
        };
        for item in &rc.items {
            check(src, &item.expr);
        }
    }
}
