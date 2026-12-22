use super::*;
use relate_names::SmallName;

#[test]
fn test_parse_simple_match_return() {
    let stmt = parse("MATCH (n) RETURN n").unwrap();
    assert_eq!(stmt.clauses.len(), 2);
    match &stmt.clauses[0] {
        Clause::Match(m) => {
            assert!(!m.optional);
            assert_eq!(m.pattern.len(), 1);
            assert_eq!(m.pattern[0].elements.len(), 1);
            match &m.pattern[0].elements[0] {
                PatternElement::Node(n) => {
                    assert_eq!(n.variable, Some("n".into()));
                }
                _ => panic!("expected node pattern"),
            }
        }
        _ => panic!("expected match clause"),
    }
    match &stmt.clauses[1] {
        Clause::Return(r) => {
            assert_eq!(r.items.len(), 1);
            match &r.items[0].expr.kind {
                ExprKind::Variable(name) => assert_eq!(name, "n"),
                _ => panic!("expected variable"),
            }
        }
        _ => panic!("expected return clause"),
    }
}

#[test]
fn test_parse_match_with_labels() {
    let stmt = parse("MATCH (n:Person) RETURN n").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[0] {
            PatternElement::Node(n) => {
                assert_eq!(
                    n.label_expr.as_ref().and_then(|e| e.as_label_list()),
                    Some(vec!["Person".into()])
                );
            }
            _ => panic!("expected node"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_match_with_properties() {
    let stmt = parse("MATCH (n:Person {name: 'Alice'}) RETURN n").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[0] {
            PatternElement::Node(n) => {
                assert!(n.properties.is_present());
                let entries = n.properties.map_entries();
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].0, "name");
                assert_eq!(
                    entries[0].1,
                    Expr::unspanned(ExprKind::Literal(LiteralValue::String("Alice".into())))
                );
            }
            _ => panic!("expected node"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_relationship() {
    let stmt = parse("MATCH (a)-[r:KNOWS]->(b) RETURN a, b").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => {
            assert_eq!(m.pattern[0].elements.len(), 3);
            match &m.pattern[0].elements[1] {
                PatternElement::Relationship(r) => {
                    assert_eq!(r.variable, Some("r".into()));
                    assert_eq!(
                        r.type_expr.as_ref().and_then(|e| e.as_label_list()),
                        Some(vec!["KNOWS".into()])
                    );
                    assert_eq!(r.direction, Direction::Right);
                }
                _ => panic!("expected relationship"),
            }
        }
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_left_arrow() {
    let stmt = parse("MATCH (a)<-[r]-(b) RETURN a").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[1] {
            PatternElement::Relationship(r) => {
                assert_eq!(r.direction, Direction::Left);
            }
            _ => panic!("expected relationship"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_undirected() {
    let stmt = parse("MATCH (a)-[r]-(b) RETURN a").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[1] {
            PatternElement::Relationship(r) => {
                assert_eq!(r.direction, Direction::Both);
            }
            _ => panic!("expected relationship"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_spaced_arrowhead_is_the_right_arrow() {
    // A `>` spaced from the tail dash is the right arrowhead, exactly like
    // the glued `->` (live Neo4j plans the spaced spelling): with the
    // bracket body, without it, and with an inline element WHERE inside
    // the brackets whose own comparison `>` is read before the tail runs.
    // The clause-level comparison after the pattern is untouched too.
    for q in [
        "MATCH (a)-[:R*2]- >(b) RETURN b",
        "MATCH (a) - [:R*2] - > (b) RETURN b",
        "MATCH (a)-- >(b) RETURN b",
        "MATCH (a)-[r WHERE r.p > 1]- >(b) RETURN b",
        "MATCH (a)-[:R]- >(b) WHERE a.x > 1 RETURN b",
    ] {
        let stmt = parse_ok(q);
        match &match_clause(&stmt).pattern[0].elements[1] {
            PatternElement::Relationship(r) => {
                assert_eq!(r.direction, Direction::Right, "{q}");
            }
            _ => panic!("{q}: expected relationship"),
        }
    }
}

#[test]
fn test_spaced_arrowhead_keeps_the_direction_matrix() {
    // The spaced head/tail spellings land on the same matrix cells as
    // their glued twins: a left head with a right head (spaced or glued,
    // mixed freely) is BOTH, a left head without one is LEFT, and a bare
    // pair of dashes stays BOTH. The glued spellings are the controls.
    for (q, want) in [
        ("MATCH (a)-[:R]- >(b) RETURN b", Direction::Right),
        ("MATCH (a)-- >(b) RETURN b", Direction::Right),
        ("MATCH (a)<-[:R]- >(b) RETURN b", Direction::Both),
        ("MATCH (a)<- - >(b) RETURN b", Direction::Both),
        ("MATCH (a)< -[:R]-> (b) RETURN b", Direction::Both),
        ("MATCH (a)< -[:R]- > (b) RETURN b", Direction::Both),
        ("MATCH (a)< -- (b) RETURN b", Direction::Left),
        ("MATCH (a)< -[:R]- (b) RETURN b", Direction::Left),
        ("MATCH (a)-[:R]-(b) RETURN b", Direction::Both),
        ("MATCH (a)--(b) RETURN b", Direction::Both),
        ("MATCH (a)<-[:R]-(b) RETURN b", Direction::Left),
        ("MATCH (a)<--(b) RETURN b", Direction::Left),
        ("MATCH (a)-[:R]->(b) RETURN b", Direction::Right),
        ("MATCH (a)<-[:R]->(b) RETURN b", Direction::Both),
    ] {
        let stmt = parse_ok(q);
        match &match_clause(&stmt).pattern[0].elements[1] {
            PatternElement::Relationship(r) => {
                assert_eq!(r.direction, want, "{q}");
            }
            _ => panic!("{q}: expected relationship"),
        }
    }
}

#[test]
fn test_single_dash_arrowhead_spaced_or_glued_stays_rejected() {
    // A lone head dash (no bracket body, no closing dash) cannot carry an
    // arrowhead: the glued `->` and the spaced `- >` both stay rejections,
    // each reported from the relationship pattern itself -- the head names
    // what a head may be, the tail what a tail may be. A `<` that is not
    // followed by the head dash rejects the same way.
    let tail =
        parse("MATCH (a) - > (b) RETURN b").expect_err("the spaced single-dash form must reject");
    assert!(
        tail.message.contains("expected -> or -, got"),
        "wrong error: {}",
        tail.message
    );
    let head =
        parse("MATCH (a)->(b) RETURN b").expect_err("the glued single-dash form must reject");
    assert!(
        head.message.contains("expected - or <-, got"),
        "wrong error: {}",
        head.message
    );
    let left =
        parse("MATCH (a) < (b) RETURN b").expect_err("a `<` without its head dash must reject");
    assert!(
        left.message.contains("expected - after <, got"),
        "wrong error: {}",
        left.message
    );
}

#[test]
fn test_unicode_dash_and_arrowhead_spellings_keep_the_direction_matrix() {
    // The openCypher oC_Dash / oC_LeftArrowHead / oC_RightArrowHead
    // Unicode alternatives land on the same direction-matrix cells as
    // their ASCII twins, mixed freely per position: the plain head dash
    // and the tail dash accept either spelling family, the spaced left
    // head is the ASCII `<` or a Unicode left head followed by a dash of
    // either family, and the spaced right head is the ASCII `>` or a
    // Unicode right head. The fused ASCII `->` has no Unicode twin — the
    // lexer emits each Unicode spelling as its own single-character
    // token, and the head reader composes them — so a Unicode tail dash
    // composes with the fused tail too.
    for (q, want) in [
        ("MATCH (a)–[r]–(b) RETURN b", Direction::Both),
        ("MATCH (a)–[r]-(b) RETURN b", Direction::Both),
        ("MATCH (a)-[r]–(b) RETURN b", Direction::Both),
        ("MATCH (a)––(b) RETURN b", Direction::Both),
        ("MATCH (a)—[r]−(b) RETURN b", Direction::Both),
        ("MATCH (a)–[r]–⟩(b) RETURN b", Direction::Right),
        ("MATCH (a)-[r]-⟩(b) RETURN b", Direction::Right),
        ("MATCH (a)–[r]–>(b) RETURN b", Direction::Right),
        ("MATCH (a)–[r]->(b) RETURN b", Direction::Right),
        ("MATCH (a)⟨–[r]–(b) RETURN b", Direction::Left),
        ("MATCH (a)⟨-[r]-(b) RETURN b", Direction::Left),
        ("MATCH (a)<–[r]–(b) RETURN b", Direction::Left),
        ("MATCH (a)⟨––(b) RETURN b", Direction::Left),
        ("MATCH (a)⟨–[r]–⟩(b) RETURN b", Direction::Both),
        ("MATCH (a)<-[r]–⟩(b) RETURN b", Direction::Both),
        ("MATCH (a)<–[r]->(b) RETURN b", Direction::Both),
    ] {
        let stmt = parse_ok(q);
        match &match_clause(&stmt).pattern[0].elements[1] {
            PatternElement::Relationship(r) => {
                assert_eq!(r.direction, want, "{q}");
            }
            _ => panic!("{q}: expected relationship"),
        }
    }
}

#[test]
fn test_unicode_spellings_compose_with_pattern_bodies() {
    // The Unicode heads compose with the bracket body's own grammar —
    // types, hop bounds, an inline element WHERE whose comparison
    // operators stay ASCII — with the GPM postfix quantifier after the
    // tail dash, and inside a quantified parenthesized subpath group.
    fn first_relationship(elements: &[PatternElement]) -> Option<&RelPattern> {
        elements.iter().find_map(|e| match e {
            PatternElement::Relationship(r) => Some(&r.node),
            PatternElement::Quantified(q) => first_relationship(&q.elements),
            PatternElement::Node(_) => None,
        })
    }
    for (q, want) in [
        (
            "MATCH (a)⟨–[r:R*1..2 WHERE r.p > 1]–⟩(b) RETURN b",
            Direction::Both,
        ),
        ("MATCH (a)–[r]–+(b) RETURN b", Direction::Both),
        ("MATCH p = ((a)⟨–[r]–(b)){1,2} RETURN p", Direction::Left),
    ] {
        let stmt = parse_ok(q);
        let rel = first_relationship(&match_clause(&stmt).pattern[0].elements)
            .unwrap_or_else(|| panic!("{q}: expected a relationship element"));
        assert_eq!(rel.direction, want, "{q}");
    }
}

#[test]
fn test_unicode_single_dash_forms_and_operator_sites_stay_rejected() {
    // The single-dash forms (a head dash or a left head without the
    // closing tail dash) stay rejections whatever the spelling family,
    // reported from the relationship pattern itself; and every
    // operator site keeps its ASCII-only dash — arithmetic, unary
    // minus, `-=` and list-slice negatives never accept a Unicode dash,
    // each rejection surfacing the character-level
    // `InvalidUnicodeCharacter` detail (the Mathematical3 [1] class).
    for q in [
        "MATCH (a)–⟩(b) RETURN b",
        "MATCH (a)-⟩(b) RETURN b",
        "MATCH (a)–>(b) RETURN b",
        "MATCH (a)⟨(b) RETURN b",
        "MATCH (a)⟨-(b) RETURN b",
        "MATCH (a)–(b) RETURN b",
        "RETURN (a)⟨(b)",
        "RETURN 1 – 2",
        "RETURN –1",
        "MATCH (n) SET n.x –= 1",
        "RETURN xs[–1]",
    ] {
        assert!(parse(q).is_err(), "{q} must stay rejected");
    }
    let tail = parse("MATCH (a)–⟩(b) RETURN b").unwrap_err();
    assert!(
        tail.message.contains("expected -> or -, got"),
        "wrong error: {}",
        tail.message
    );
    assert_eq!(tail.detail, Some("InvalidUnicodeCharacter"), "{tail}");
    let left = parse("MATCH (a)⟨(b) RETURN b").unwrap_err();
    assert!(
        left.message.contains("expected - after ⟨, got"),
        "wrong error: {}",
        left.message
    );
    // The subtraction rejection keeps the TCK Mathematical3 [1] shape:
    // a SyntaxError whose detail is the character-level
    // InvalidUnicodeCharacter, positioned at the offending character.
    let sub = parse("RETURN 42 — 41").unwrap_err();
    assert_eq!(sub.detail, Some("InvalidUnicodeCharacter"), "{sub}");
    assert_eq!((sub.line, sub.col), (1, 11), "{sub}");
}

#[test]
fn test_expression_comparisons_survive_the_spaced_head_acceptance() {
    // The spaced left head is a pattern-body form: in an expression a `<`
    // after a `)` keeps its comparison meaning, so `(a) < (b)` and the
    // unary-minus shape `(a) < -1` stay comparisons (never pattern
    // predicates), each lowering to the same comparison tree as its
    // unparenthesized twin.
    for (q, twin) in [
        ("RETURN (a) < (b)", "RETURN a < b"),
        ("RETURN (a) < -1", "RETURN a < -1"),
        ("RETURN (1) < (2)", "RETURN 1 < 2"),
    ] {
        let (stmt, twin_stmt) = (parse_ok(q), parse_ok(twin));
        let (Clause::Return(r), Clause::Return(tr)) = (&stmt.clauses[0], &twin_stmt.clauses[0])
        else {
            panic!("{q}: expected a RETURN");
        };
        assert!(
            matches!(&r.items[0].expr.kind, ExprKind::Comparison(_)),
            "{q}: expected a comparison, got {:?}",
            r.items[0].expr
        );
        assert!(
            matches!(&tr.items[0].expr.kind, ExprKind::Comparison(_)),
            "{twin}: expected a comparison, got {:?}",
            tr.items[0].expr
        );
    }
}

#[test]
fn test_parenthesised_operand_before_subtraction_is_not_a_pattern() {
    // A `-` after a parenthesised operand starts a relationship only when
    // a relationship can continue past it (`[`, `-`, `->`): otherwise it
    // is a subtraction over the parenthesised operand, never a broken
    // relationship pattern.
    for (q, op) in [
        ("WITH 5 AS l2 RETURN (l2) - 3 AS c", "-"),
        ("WITH 5 AS l2 RETURN (l2) - (3) AS c", "-"),
        ("WITH 5 AS l2, 1 AS m RETURN (l2) - (avg(m)) AS c", "-"),
        ("WITH 5 AS l2 RETURN ((l2)) - (3) AS c", "-"),
        ("WITH 5 AS l2 RETURN (l2) + (3) AS c", "+"),
        ("MATCH (n) RETURN (n.x) - 1 AS c", "-"),
    ] {
        let expr = return_expr(&parse_ok(q)).clone();
        let ExprKind::Binary(b) = &expr.kind else {
            panic!("{q}: expected a binary arithmetic expression, got {expr:?}");
        };
        assert_eq!(b.op, op, "{q}");
        assert!(
            matches!(&b.left.kind, ExprKind::Paren(_)),
            "{q}: left operand {:?}",
            b.left
        );
    }
}

#[test]
fn test_list_element_before_subtraction_is_not_a_pattern_comprehension() {
    // The `[` gate shares the node-pattern probe: `[(l2) - 3]` is a list
    // holding a subtraction, not a pattern comprehension.
    let q = "WITH 5 AS l2 RETURN [(l2) - 3] AS c";
    let stmt = parse_ok(q);
    let ExprKind::List(elements) = &return_expr(&stmt).kind else {
        panic!("{q}: expected a list literal, got {:?}", return_expr(&stmt));
    };
    let [Expr {
        kind: ExprKind::Binary(b),
        ..
    }] = elements.as_slice()
    else {
        panic!("{q}: expected one subtraction element, got {elements:?}");
    };
    assert_eq!(b.op, "-", "{q}");
    assert!(
        matches!(&b.left.kind, ExprKind::Paren(_)),
        "{q}: left operand {:?}",
        b.left
    );
}

#[test]
fn test_relationship_continuations_after_a_parenthesised_node_stay_patterns() {
    // Every relationship spelling still reads as a pattern in expression
    // position: the pattern predicate after WHERE and the pattern
    // comprehension after `[` — the Unicode spellings included, through
    // the same head classification the ASCII pair flows through.
    for rel in [
        "-->",
        "<--",
        "--",
        "<-->",
        "-[:R]->",
        "<-[:R]-",
        "-[r]-",
        "-[*1..2]->",
        "–[r]–",
        "⟨–[r]–",
        "–[r]–⟩",
    ] {
        let q = format!("MATCH (a), (b) WHERE (a){rel}(b) RETURN a");
        let stmt = parse_ok(&q);
        let where_expr = &match_clause(&stmt).where_expr;
        assert!(
            matches!(
                where_expr,
                Some(Expr {
                    kind: ExprKind::PatternPredicate(_),
                    ..
                })
            ),
            "{q}: expected a pattern predicate, got {where_expr:?}"
        );
        let q = format!("MATCH (a) RETURN [(a){rel}(m) | m.x] AS xs");
        let stmt = parse_ok(&q);
        assert!(
            matches!(&return_expr(&stmt).kind, ExprKind::PatternComprehension(_)),
            "{q}: expected a pattern comprehension, got {:?}",
            return_expr(&stmt)
        );
    }
}

#[test]
fn test_parse_where() {
    let stmt = parse("MATCH (n) WHERE n.age > 30 RETURN n").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => {
            assert!(m.where_expr.is_some());
        }
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_named_path() {
    let stmt = parse("MATCH p = (a)-[r]->(b) RETURN p").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => {
            assert_eq!(m.pattern[0].variable, Some("p".into()));
        }
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_variable_length_rel() {
    let stmt = parse("MATCH (a)-[*1..3]->(b) RETURN a").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[1] {
            PatternElement::Relationship(r) => {
                assert!(matches!(
                    r.length,
                    RelLength::VarLen {
                        min: 1,
                        max: Some(3),
                        ..
                    }
                ));
            }
            _ => panic!("expected relationship"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_pattern_predicate() {
    let stmt = parse("MATCH (n) WHERE (n)-[:KNOWS]->() RETURN n").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.where_expr.as_ref().unwrap().kind {
            ExprKind::PatternPredicate(_) => {}
            _ => panic!("expected pattern predicate"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_multiple_rel_types() {
    let stmt = parse("MATCH (a)-[:KNOWS|LIKES]->(b) RETURN a").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[1] {
            PatternElement::Relationship(r) => match &r.type_expr.as_ref().unwrap().node {
                LabelExpr::Or(parts) => {
                    let names: Vec<SmallName> = parts
                        .iter()
                        .map(|p| match p {
                            LabelExpr::Label(n) => n.clone(),
                            _ => panic!("expected label"),
                        })
                        .collect();
                    assert_eq!(names, vec!["KNOWS", "LIKES"]);
                }
                _ => panic!("expected disjunction"),
            },
            _ => panic!("expected relationship"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_multiple_patterns() {
    let stmt = parse("MATCH (a), (b) RETURN a, b").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => {
            assert_eq!(m.pattern.len(), 2);
        }
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_empty_node() {
    let stmt = parse("MATCH () RETURN 1").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[0] {
            PatternElement::Node(n) => {
                assert!(n.variable.is_none());
                assert!(n.label_expr.is_none());
            }
            _ => panic!("expected node"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_bare_star_rel() {
    let stmt = parse("MATCH (a)-[*]->(b) RETURN a").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[1] {
            PatternElement::Relationship(r) => {
                assert!(matches!(
                    r.length,
                    RelLength::VarLen {
                        min: 1,
                        max: None,
                        ..
                    }
                ));
            }
            _ => panic!("expected relationship"),
        },
        _ => panic!("expected match"),
    }
}

#[test]
fn test_parse_legacy_hop_bounds_all_spellings() {
    // All six legacy bracket-syntax hop-bound spellings (`*`, `*n`, `*n..`,
    // `*n..m`, `*..`, `*..m`) and their (min, max) lowering.
    for (q, want_min, want_max) in [
        ("MATCH (a)-[*]->(b) RETURN a", 1, None),
        ("MATCH (a)-[*3]->(b) RETURN a", 3, Some(3)),
        ("MATCH (a)-[*2..]->(b) RETURN a", 2, None),
        ("MATCH (a)-[*1..3]->(b) RETURN a", 1, Some(3)),
        ("MATCH (a)-[*..]->(b) RETURN a", 1, None),
        ("MATCH (a)-[*..4]->(b) RETURN a", 1, Some(4)),
    ] {
        let stmt = parse(q).unwrap();
        match &stmt.clauses[0] {
            Clause::Match(m) => match &m.pattern[0].elements[1] {
                PatternElement::Relationship(r) => match r.length {
                    RelLength::VarLen { min, max, .. } => {
                        assert_eq!(min, want_min, "{q}: min");
                        assert_eq!(max, want_max, "{q}: max");
                    }
                    RelLength::Single | RelLength::Quantified { .. } => {
                        panic!("{q}: expected VarLen")
                    }
                },
                _ => panic!("{q}: expected relationship"),
            },
            _ => panic!("{q}: expected match"),
        }
    }
}

#[test]
fn test_relationship_type_negation_or_wildcard_with_quantifier_accepted() {
    // The legacy bracket-syntax variable-length form accepts a type
    // expression containing negation or the wildcard: it is the same AST
    // the GPM postfix form normalizes to (CIP-28 Form 5), so the old
    // bracket-only rejection was a syntax-gap (Neo4j
    // GpmSyntaxMixingAcceptance "Var-length relationship with GPM
    // relationship type expression - OK"; the CIP-40 quantifier-mixing
    // [12] DEVIATION row is retired with it).
    assert!(parse("MATCH ()-[:!S*]->() RETURN 1").is_ok());
    assert!(parse("MATCH ()-[:%*]->() RETURN 1").is_ok());
    assert!(parse("MATCH ()-[r:!A&!B*1..5]->() RETURN r").is_ok());
    // Single-type and legacy pipe-disjunction quantified patterns remain valid.
    assert!(parse("MATCH ()-[:S*]->() RETURN 1").is_ok());
    assert!(parse("MATCH ()-[:S|T*1..2]->() RETURN 1").is_ok());
    assert!(parse("MATCH ()-[:(S)*]->() RETURN 1").is_ok());
}

#[test]
fn test_node_and_relationship_element_pattern_where() {
    assert!(parse("MATCH (n WHERE n:A&B)-[r]->(m) RETURN n").is_ok());
    assert!(parse("MATCH (n)-[r WHERE r:!S|!T]->(m) RETURN n").is_ok());
}

#[test]
fn test_parenthesized_path_pattern_where() {
    let stmt = parse("MATCH ((n)-[r]->(m) WHERE n.p > m.q AND r:S) RETURN n").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(mc) => {
            assert!(mc.pattern[0].where_expr.is_some());
            assert_eq!(mc.pattern[0].elements.len(), 3);
        }
        other => panic!("expected match, got {other:?}"),
    }
}

#[test]
fn test_path_variable_on_top_level_parenthesized_pattern() {
    // CIP-19 basic-structure #15: `p = ((a)-[r]->(b))`.
    let stmt = parse("MATCH p = ((a)-[r:T]->(b)) RETURN p").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(mc) => {
            assert_eq!(
                mc.pattern[0].variable.as_ref(),
                Some(&SmallName::from_name("p"))
            );
            assert_eq!(mc.pattern[0].elements.len(), 3);
        }
        other => panic!("expected match, got {other:?}"),
    }
}

#[test]
fn test_path_variable_on_top_level_parenthesized_pattern_with_where() {
    let stmt = parse("MATCH p = ((a)-[r:T]->(b) WHERE a.p > b.q) RETURN p").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(mc) => {
            assert_eq!(
                mc.pattern[0].variable.as_ref(),
                Some(&SmallName::from_name("p"))
            );
            assert!(mc.pattern[0].where_expr.is_some());
        }
        other => panic!("expected match, got {other:?}"),
    }
}

#[test]
fn test_inline_where_on_legacy_var_length_accepted() {
    // `-[r*1..5 WHERE ...]->` is the same AST the GPM postfix form
    // `-[r WHERE ...]->{1,5}` normalizes to (CIP-28 Form 5), so the old
    // bracket-only rejection was a syntax-gap (Neo4j
    // GpmSyntaxMixingAcceptance "Var-length relationship with inline
    // predicate - OK"; the quantifier-mixing DEVIATION row is
    // retired with it).
    let stmt = parse("MATCH ()-[r*1..5 WHERE r.p > 30]->() RETURN r").unwrap();
    match &stmt.clauses[0] {
        Clause::Match(m) => match &m.pattern[0].elements[1] {
            PatternElement::Relationship(r) => {
                assert!(matches!(
                    r.length,
                    RelLength::VarLen {
                        min: 1,
                        max: Some(5),
                        ..
                    }
                ));
                assert!(r.where_expr.is_some());
            }
            other => panic!("expected relationship, got {other:?}"),
        },
        other => panic!("expected match, got {other:?}"),
    }
    assert!(parse("MATCH ()-[r WHERE r.p > 30]->{1,5}() RETURN r").is_ok());
}

#[test]
fn test_pattern_comprehension_quantifiers_isolated_from_clause_forms() {
    // A pattern comprehension's inner pattern is its own pattern context
    // for the quantifier-mixing check: a legacy bracket quantifier inside
    // a comprehension nested in a quantified path pattern's WHERE is
    // legal (Neo4j QuantifiedPathPatternAcceptance "Pattern comprehension
    // containing a variable-length relationship inside a QPP is
    // allowed")...
    assert!(parse(
        "MATCH ( (a)-[]-(b)-[]-(c) WHERE size([(a)-[:Z*1..2]->(:X) | a]) > 0 )+ RETURN *"
    )
    .is_ok());
    // ...while two comprehensions' quantifier forms still combine with
    // each other in the same clause (CIP-40 quantifier-mixing scenario
    // 10), and the clause's own forms still combine with each other
    // (scenario 3).
    let err = parse("RETURN [(n)-[*3]-(m) | m], [(n WHERE (n)--+(m))--(o) | o]")
        .expect_err("the clause's own mixed forms reject");
    assert!(err.to_string().contains("MixedQuantifiers"), "{err}");
    assert!(parse("MATCH ()-[r:A*1..2]->+() RETURN r").is_err());
}

#[test]
fn test_tree_cache_replay_keeps_a_comprehensions_quantifier_scope() {
    // The tree cache's take must not replay the parking context's
    // quantifier state into a comprehension body: the clause-local
    // group is reset at the body's entry (the isolation the test above
    // pins), so the body's own form-mixing rejection — a legacy bracket
    // quantifier beside a GPM postfix form inside the comprehension —
    // fires whatever quantifier the enclosing clause carries. Both
    // paths reject with the quantifier-mixing rejection itself, never
    // another error the ambiguity could route to.
    let inner = "(m WHERE [(x WHERE (x)-[:B*1..2]->(z) AND (x)-->+(y))-[:C]->(w) | x] <> [])";
    for outer in ["[:A]", "[:A*1..2]"] {
        let err = parse(&format!("MATCH (n)-{outer}->{inner} RETURN n"))
            .expect_err("the comprehension-local mixed forms reject");
        assert!(
            err.to_string().contains("MixedQuantifiers"),
            "the typed rejection, not another error: {err}"
        );
    }
}

#[test]
fn test_call_subquery_body_is_one_label_scope() {
    // A CALL subquery's body is one label-mixing scope *per side*: mixing
    // colon-conjunction in one read clause with the IS introducer or a GQL
    // symbol in another read clause is rejected (Neo4j
    // GpmSyntaxMixingAcceptance "Conflicting syntax in separate statements
    // within a CALL subquery").
    assert!(parse("CALL () { MATCH (n:A:B) MATCH (n)--(m:A&!B) RETURN * } RETURN n").is_err());
    assert!(parse("CALL () { MATCH (n:A:B) MATCH (n)--(IS A) RETURN * } RETURN n").is_err());
    // Two write clauses combine too, and MERGE counts as both sides.
    assert!(parse("CALL () { CREATE (n:A:B) CREATE (m:C&D) RETURN * } RETURN *").is_err());
    assert!(parse("CALL () { MERGE (n:A:B) CREATE (m IS C) RETURN * } RETURN *").is_err());
    // A read clause and a write clause do NOT combine: the pinned
    // acceptance row pairs `MATCH (n:A:B)` with a CREATE using `IS`, which
    // live Neo4j 2026.09 accepts.
    assert!(
        parse("CALL () { MATCH (n:A:B) CREATE (n)-[IS R]->(m IS B) RETURN * } RETURN n").is_ok()
    );
    // ...while a body whose statements each stay on one side of the
    // mixing line still parses (Neo4j GpmSyntaxMixingAllowedAcceptance
    // "Mixing GPM and non-GPM of unrelated features within a subquery").
    assert!(parse("CALL () { MATCH (n:A:B) MATCH (n)--+(:A) RETURN * } RETURN n").is_ok());
    assert!(
        parse("CALL () { MATCH (:A)-[*1..5]->(m:B) WITH m:!A AS n RETURN n } RETURN n").is_ok()
    );
    // The same mixing inside one clause still errors...
    assert!(parse("MATCH (n:A:B)-[IS R]->(m) RETURN n").is_err());
    // ...and an EXISTS/COUNT subquery *expression* still bubbles its
    // label usage into the enclosing clause (CIP-40
    // label-expression-mixing scenarios 11/12).
    assert!(parse("MATCH (n:A:B) WHERE EXISTS { MATCH (m:C|D) } RETURN n").is_err());
    assert!(parse("RETURN COUNT { MATCH (n:A:B) MATCH (m:C|D) RETURN m } AS c").is_err());
}

#[test]
fn test_pattern_comprehension_with_inline_node_predicate() {
    // CIP-17/CIP-18: the node pattern's own `WHERE` runs to the node's
    // closing paren, so the comprehension (not a list literal) wins.
    let stmt = parse("RETURN [(a:A WHERE a.prop > 1)-[r]-(b:B) | a.prop] AS result").unwrap();
    let Clause::Return(ret) = &stmt.clauses[0] else {
        panic!("expected return");
    };
    let ExprKind::PatternComprehension(pc) = &ret.items[0].expr.kind else {
        panic!(
            "expected pattern comprehension, got {:?}",
            ret.items[0].expr
        );
    };
    let PatternElement::Node(node) = &pc.pattern.elements[0] else {
        panic!("expected node pattern");
    };
    assert!(node.where_expr.is_some());
}

#[test]
fn test_pattern_comprehension_predicate_references_later_element() {
    // A predicate on one element may reference another element declared
    // later in the same pattern (CIP-17/CIP-18 5.2.1).
    let stmt =
        parse("RETURN [(a:A WHERE b.prop > 1)-[r]-(b:B) | [a.prop, b.prop]] AS result").unwrap();
    let Clause::Return(ret) = &stmt.clauses[0] else {
        panic!("expected return");
    };
    assert!(matches!(
        &ret.items[0].expr.kind,
        ExprKind::PatternComprehension(_)
    ));
}

#[test]
fn test_pattern_comprehension_where_label_expression() {
    // The comprehension's own WHERE ends in a label predicate; the `|` must
    // be read as the map separator, not a label disjunction.
    let stmt =
        parse("MATCH (n) RETURN [p = (n)-->() WHERE last(nodes(p)):End | p] AS list").unwrap();
    let Clause::Return(ret) = &stmt.clauses[1] else {
        panic!("expected return");
    };
    let ExprKind::PatternComprehension(pc) = &ret.items[0].expr.kind else {
        panic!("expected pattern comprehension");
    };
    assert!(matches!(
        pc.where_expr,
        Some(Expr {
            kind: ExprKind::HasLabel(_),
            ..
        })
    ));
}

#[test]
fn test_path_and_subpath_variables_bind_same_pattern() {
    let stmt = parse("MATCH p = ANY SHORTEST (q = (:A)-->+(:B)) RETURN p = q AS result").unwrap();
    let Clause::Match(mc) = &stmt.clauses[0] else {
        panic!("expected match");
    };
    assert_eq!(
        mc.pattern[0].variable.as_ref(),
        Some(&SmallName::from_name("p"))
    );
    assert_eq!(
        mc.pattern[0].subpath_variable.as_ref(),
        Some(&SmallName::from_name("q"))
    );
    assert_eq!(mc.pattern[0].path_names().collect::<Vec<_>>(), ["p", "q"]);
}

#[test]
fn test_path_names_of_unnamed_path_is_empty() {
    let stmt = parse("MATCH (n) RETURN n").unwrap();
    let Clause::Match(mc) = &stmt.clauses[0] else {
        panic!("expected match");
    };
    assert!(mc.pattern[0].path_names().next().is_none());
}

/// A doubly-parenthesized named group files its name on the inner path's
/// `subpath_variable` (the inner group is itself a `q = …` group), so the
/// outer propagation must read both fields — taking only `inner.variable`
/// dropped the name for `p = ((q = (:A)-->(:B)))`.
#[test]
fn nested_named_groups_keep_their_sub_path_variable() {
    let stmt = parse_ok("MATCH p = ((q = (:A)-->(:B))) RETURN p");
    assert_eq!(
        match_clause(&stmt).pattern[0].subpath_variable.as_ref(),
        Some(&SmallName::from_name("q"))
    );
}

/// A named unquantified group is 42N42 outside a named path or a
/// selective search — including a name adopted from a nested group,
/// which the gate reads through the same `carried_name()` accessor the
/// adoption uses (live Neo4j 2026.10 rejects both spellings with 42N42).
#[test]
fn named_unquantified_groups_reject_outside_a_named_or_selective_path() {
    for q in [
        "MATCH ((q = (:A)-->(:B))) RETURN q",
        "MATCH (( (x = (:A)) )) RETURN 1",
    ] {
        let err = parse(q).expect_err("expected the sub-path-binding rejection");
        assert!(
            err.message.starts_with("UnsupportedSubPathBinding"),
            "{q}: wrong error: {}",
            err.message
        );
    }
    // The enclosing name keeps the CIP-28 sub-path form (the extension
    // the gate's comment records).
    assert!(parse("MATCH p = ((q = (:A)-->(:B))) RETURN p").is_ok());
}
