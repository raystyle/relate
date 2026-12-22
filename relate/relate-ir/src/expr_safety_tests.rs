use std::collections::HashSet;

use relate_names::{FunctionName, SmallName, Token};

use super::*;
use crate::{
    ChronoOp, Clause, Direction, DynamicLabelQuantifier, LabelExpr, MatchMode, NodePattern,
    PathPattern, PatternElement, PredefinedType, Projection, QuantifiedPathPattern, QuantifierKind,
    RelPattern, RelQuantification, TypeExpr, WithOrigin,
};

fn var(name: &str) -> Expr {
    Expr::Variable(SmallName::from(name))
}

fn prop(v: &str, k: &str) -> Expr {
    Expr::Property {
        expr: Box::new(var(v)),
        key: SmallName::from(k),
        key_id: Token::Unresolved,
    }
}

fn bin(op: BinaryOp, left: Expr, right: Expr) -> Expr {
    Expr::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    }
}

fn unary(op: UnaryOp, expr: Expr) -> Expr {
    Expr::Unary {
        op,
        expr: Box::new(expr),
    }
}

fn call(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Function {
        name: FunctionName::from(name),
        distinct: false,
        args,
    }
}

fn sample_kinds() -> BindingKinds {
    let mut kinds = BindingKinds::new();
    kinds.record_patterns(&[PathPattern {
        variable: Some(SmallName::from("p")),
        nodes: vec![NodePattern {
            variable: Some(SmallName::from("a")),
            ..NodePattern::anonymous()
        }],
        rels: vec![
            RelPattern {
                variable: Some(SmallName::from("r")),
                direction: Direction::Outgoing,
                ..RelPattern::anonymous()
            },
            RelPattern {
                variable: Some(SmallName::from("rs")),
                quantification: RelQuantification::VarLength {
                    min: 1,
                    max: Some(1),
                },
                direction: Direction::Outgoing,
                ..RelPattern::anonymous()
            },
        ],
        ..PathPattern::default()
    }]);
    kinds
}

#[test]
fn raise_free_predicates_are_classified_safe() {
    let kinds = sample_kinds();
    let safe_cases = [
        Expr::Bool(true),
        Expr::Null,
        bin(BinaryOp::Eq, prop("a", "id"), Expr::Int(1)),
        bin(BinaryOp::Eq, prop("a", "name"), Expr::String("x".into())),
        bin(BinaryOp::Gt, prop("a", "age"), Expr::Int(10)),
        bin(BinaryOp::Eq, prop("a", "k"), Expr::Parameter("p".into())),
        bin(
            BinaryOp::StartsWith,
            prop("a", "name"),
            Expr::String("Al".into()),
        ),
        bin(
            BinaryOp::Contains,
            prop("a", "name"),
            Expr::Parameter("q".into()),
        ),
        unary(UnaryOp::IsNotNull, prop("a", "k")),
        unary(UnaryOp::IsNull, var("a")),
        bin(
            BinaryOp::In,
            prop("a", "k"),
            Expr::List(vec![Expr::Int(1), Expr::Int(2)]),
        ),
        bin(BinaryOp::In, prop("a", "k"), Expr::Null),
        Expr::LabelPredicate {
            expr: Box::new(var("a")),
            label_expr: LabelExpr::Label(SmallName::from("Person")),
            strict: true,
        },
        Expr::LabelPredicate {
            expr: Box::new(var("x")),
            label_expr: LabelExpr::Or(vec![
                LabelExpr::Label(SmallName::from("A")),
                LabelExpr::Label(SmallName::from("B")),
            ]),
            strict: false,
        },
        Expr::IsType {
            expr: Box::new(prop("a", "k")),
            type_expr: TypeExpr::Predefined {
                kind: PredefinedType::Integer,
                not_null: false,
            },
            negated: false,
        },
        Expr::ChronoCompare {
            op: ChronoOp::After,
            left: Box::new(prop("a", "ts")),
            right: Box::new(Expr::Parameter("cutoff".into())),
            negated: false,
        },
        bin(BinaryOp::Gt, call("id", vec![var("a")]), Expr::Int(0)),
        bin(BinaryOp::Lte, call("length", vec![var("p")]), Expr::Int(3)),
        unary(
            UnaryOp::Not,
            bin(
                BinaryOp::Or,
                bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(1)),
                bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(2)),
            ),
        ),
        Expr::Quantifier {
            kind: QuantifierKind::All,
            ident: SmallName::from("rel"),
            list: Box::new(call("relationships", vec![var("p")])),
            predicate: Box::new(unary(UnaryOp::IsNull, prop("rel", "blocked"))),
        },
        Expr::Quantifier {
            kind: QuantifierKind::None,
            ident: SmallName::from("n"),
            list: Box::new(call("nodes", vec![var("p")])),
            predicate: Box::new(bin(BinaryOp::Eq, prop("n", "bad"), Expr::Bool(true))),
        },
        Expr::Quantifier {
            kind: QuantifierKind::All,
            ident: SmallName::from("rel"),
            list: Box::new(var("rs")),
            predicate: Box::new(bin(BinaryOp::Eq, prop("rel", "k"), Expr::Int(1))),
        },
        Expr::Quantifier {
            kind: QuantifierKind::All,
            ident: SmallName::from("x"),
            list: Box::new(Expr::List(vec![Expr::Int(1), Expr::Int(2)])),
            predicate: Box::new(bin(BinaryOp::Gt, var("x"), Expr::Int(0))),
        },
    ];
    for expr in &safe_cases {
        assert!(kinds.cannot_raise(expr), "expected raise-free: {expr:?}");
    }
}

#[test]
fn fallible_predicates_are_rejected() {
    let kinds = sample_kinds();
    let fallible_cases = [
        // Arithmetic overflow / type error / division by zero
        bin(
            BinaryOp::Gt,
            bin(BinaryOp::Add, prop("a", "v"), Expr::Int(1)),
            Expr::Int(0),
        ),
        bin(
            BinaryOp::Gt,
            bin(BinaryOp::Div, Expr::Int(1), prop("a", "v")),
            Expr::Int(0),
        ),
        bin(
            BinaryOp::Gt,
            unary(UnaryOp::Minus, prop("a", "v")),
            Expr::Int(0),
        ),
        // Raising function calls
        unary(
            UnaryOp::IsNotNull,
            call(
                "point",
                vec![Expr::Map(vec![
                    ("x".to_owned(), prop("a", "v")),
                    ("y".to_owned(), Expr::Int(0)),
                ])],
            ),
        ),
        bin(
            BinaryOp::Eq,
            call("toLower", vec![prop("a", "name")]),
            Expr::String("x".into()),
        ),
        // Regex can raise InvalidRegex or TypeError
        bin(
            BinaryOp::Regex,
            prop("a", "name"),
            Expr::String(".*".into()),
        ),
        // IN with unknown container (parameter / property / map)
        bin(BinaryOp::In, prop("a", "k"), Expr::Parameter("ks".into())),
        bin(BinaryOp::In, prop("a", "k"), prop("a", "list")),
        bin(
            BinaryOp::In,
            prop("a", "k"),
            Expr::Map(vec![("x".to_owned(), Expr::Int(1))]),
        ),
        // Bare boolean property raises on non-boolean values
        prop("a", "flag"),
        unary(UnaryOp::Not, prop("a", "flag")),
        // Nested property read raises when intermediate is scalar
        bin(
            BinaryOp::Eq,
            Expr::Property {
                expr: Box::new(prop("a", "nested")),
                key: SmallName::from("k"),
                key_id: Token::Unresolved,
            },
            Expr::Int(1),
        ),
        // Dynamic label expression can raise on non-string
        Expr::LabelPredicate {
            expr: Box::new(var("a")),
            label_expr: LabelExpr::Dynamic {
                expr: Box::new(prop("a", "lbl")),
                quantifier: DynamicLabelQuantifier::Default,
            },
            strict: true,
        },
        // Strict label predicate on unproven variable raises on non-entity
        Expr::LabelPredicate {
            expr: Box::new(var("unknown")),
            label_expr: LabelExpr::Label(SmallName::from("Person")),
            strict: true,
        },
        // Property read on unproven / path / element-list variable
        bin(BinaryOp::Eq, prop("unknown", "k"), Expr::Int(1)),
        bin(BinaryOp::Eq, prop("p", "k"), Expr::Int(1)),
        bin(BinaryOp::Eq, prop("rs", "k"), Expr::Int(1)),
        // OR with a fallible arm is fallible as a whole
        bin(
            BinaryOp::Or,
            bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(1)),
            bin(
                BinaryOp::Gt,
                bin(BinaryOp::Add, prop("a", "v"), Expr::Int(1)),
                Expr::Int(0),
            ),
        ),
        // Quantifier over literal list shadowing element `a` cannot read `a.k`
        Expr::Quantifier {
            kind: QuantifierKind::All,
            ident: SmallName::from("a"),
            list: Box::new(Expr::List(vec![Expr::Int(1), Expr::Int(2)])),
            predicate: Box::new(bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(1))),
        },
        // Quantifier with fallible inner predicate
        Expr::Quantifier {
            kind: QuantifierKind::All,
            ident: SmallName::from("rel"),
            list: Box::new(call("relationships", vec![var("p")])),
            predicate: Box::new(bin(
                BinaryOp::Gt,
                bin(BinaryOp::Add, prop("rel", "w"), Expr::Int(1)),
                Expr::Int(0),
            )),
        },
    ];
    for expr in &fallible_cases {
        assert!(!kinds.cannot_raise(expr), "expected fallible: {expr:?}");
    }
}

#[test]
fn boolean_prop_classifier_admits_only_bool_props_and_raise_free() {
    let own = |name: &str| name == "u";
    assert!(is_boolean_prop_predicate(&prop("u", "active"), own));
    assert!(is_boolean_prop_predicate(
        &unary(UnaryOp::Not, prop("u", "active")),
        own
    ));
    assert!(is_boolean_prop_predicate(
        &bin(
            BinaryOp::And,
            prop("u", "active"),
            bin(BinaryOp::Gt, prop("u", "age"), Expr::Int(10))
        ),
        own
    ));
    assert!(!is_boolean_prop_predicate(
        &bin(
            BinaryOp::Gt,
            bin(BinaryOp::Add, prop("u", "age"), Expr::Int(1)),
            Expr::Int(10)
        ),
        own
    ));
}

#[test]
fn binding_kinds_tracks_match_optional_with_and_delete() {
    let mut kinds = BindingKinds::new();
    let plain_match = Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns: vec![PathPattern {
            variable: Some(SmallName::from("p")),
            nodes: vec![
                NodePattern {
                    variable: Some(SmallName::from("a")),
                    ..NodePattern::anonymous()
                },
                NodePattern {
                    variable: Some(SmallName::from("b")),
                    ..NodePattern::anonymous()
                },
            ],
            rels: vec![RelPattern {
                variable: Some(SmallName::from("rs")),
                quantification: RelQuantification::VarLength {
                    min: 1,
                    max: Some(1),
                },
                direction: Direction::Outgoing,
                ..RelPattern::anonymous()
            }],
            elements: vec![PatternElement::Quantified(QuantifiedPathPattern {
                subpath_variable: None,
                elements: vec![PatternElement::Node(NodePattern {
                    variable: Some(SmallName::from("q")),
                    ..NodePattern::anonymous()
                })],
                where_clause: None,
                min: 1,
                max: None,
            })],
            ..PathPattern::default()
        }],
        where_clause: None,
        using_index: vec![],
        using_join: vec![],
        search: None,
    };
    kinds.advance_clause(&plain_match, |_| false);
    assert!(kinds.cannot_raise(&bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(1))));
    assert!(kinds.cannot_raise(&bin(BinaryOp::Eq, prop("b", "k"), Expr::Int(1))));
    assert!(kinds.cannot_raise(&bin(
        BinaryOp::Gt,
        call("length", vec![var("p")]),
        Expr::Int(0)
    )));
    // Var-length rel is an element_list, not a single element; QPP group var `q` is not an element.
    assert!(!kinds.cannot_raise(&bin(BinaryOp::Eq, prop("rs", "k"), Expr::Int(1))));
    assert!(!kinds.cannot_raise(&bin(BinaryOp::Eq, prop("q", "k"), Expr::Int(1))));

    // OPTIONAL MATCH adds freshly bound `c`, never elevates already-bound non-elements.
    let prior = HashSet::from(["a".to_owned(), "non_elem".to_owned()]);
    let opt_match = Clause::Match {
        optional: true,
        match_mode: MatchMode::DifferentRelationships,
        patterns: vec![PathPattern {
            nodes: vec![
                NodePattern {
                    variable: Some(SmallName::from("non_elem")),
                    ..NodePattern::anonymous()
                },
                NodePattern {
                    variable: Some(SmallName::from("c")),
                    ..NodePattern::anonymous()
                },
            ],
            ..PathPattern::default()
        }],
        where_clause: None,
        using_index: vec![],
        using_join: vec![],
        search: None,
    };
    kinds.advance_clause(&opt_match, |name| prior.contains(name));
    assert!(kinds.cannot_raise(&bin(BinaryOp::Eq, prop("c", "k"), Expr::Int(1))));
    assert!(!kinds.cannot_raise(&bin(BinaryOp::Eq, prop("non_elem", "k"), Expr::Int(1))));

    // WITH projects renamed `a AS a2`, drops `b` and `c`, drops computed `1 AS x`.
    let with_clause = Clause::With {
        distinct: false,
        items: vec![
            Projection {
                expr: var("a"),
                alias: Some(SmallName::from("a2")),
                source_text: None,
            },
            Projection {
                expr: Expr::Int(1),
                alias: Some(SmallName::from("x")),
                source_text: None,
            },
        ],
        group_by: None,
        where_clause: None,
        order: vec![],
        skip: None,
        limit: None,
        origin: WithOrigin::Explicit,
    };
    kinds.advance_clause(&with_clause, |_| false);
    assert!(kinds.cannot_raise(&bin(BinaryOp::Eq, prop("a2", "k"), Expr::Int(1))));
    assert!(!kinds.cannot_raise(&bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(1))));
    assert!(!kinds.cannot_raise(&bin(BinaryOp::Eq, prop("b", "k"), Expr::Int(1))));
    assert!(!kinds.cannot_raise(&bin(BinaryOp::Eq, prop("x", "k"), Expr::Int(1))));

    // DELETE clears all live element proofs (deleted node property access raises).
    kinds.advance_clause(
        &Clause::Delete {
            detach: true,
            expressions: vec![var("a2")],
            span: relate_core::SourceSpan::default(),
        },
        |_| false,
    );
    assert!(!kinds.cannot_raise(&bin(BinaryOp::Eq, prop("a2", "k"), Expr::Int(1))));
}

#[test]
fn with_star_variable_alias_clears_stale_kind_on_overwritten_name() {
    let make_with = |items| Clause::With {
        distinct: false,
        items,
        group_by: None,
        where_clause: None,
        order: vec![],
        skip: None,
        limit: None,
        origin: WithOrigin::Explicit,
    };
    let star = Projection {
        expr: Expr::Star,
        alias: None,
        source_text: None,
    };
    let v_as_a = Projection {
        expr: var("v"),
        alias: Some(SmallName::from("a")),
        source_text: None,
    };

    // `WITH *, v AS a`: `a` was a live Element, `v` is an untracked scalar.
    // The alias must clear the stale Element kind carried by `*` on `a`.
    for items in [
        vec![star.clone(), v_as_a.clone()],
        vec![v_as_a, star.clone()],
    ] {
        let mut kinds = sample_kinds();
        assert!(kinds.cannot_raise(&bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(1))));
        kinds.advance_clause(&make_with(items), |_| false);
        assert!(
            !kinds.cannot_raise(&bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(1))),
            "aliasing untracked `v` onto `a` alongside `*` must clear `a`'s Element kind"
        );
        // Unrelated `*`-carried bindings remain intact.
        assert!(kinds.cannot_raise(&bin(BinaryOp::Eq, prop("r", "k"), Expr::Int(1))));
    }

    // `WITH *, a {.k}` (unaliased map projection whose output_name is `a`)
    // also overwrites `a` with a map and must clear its stale Element kind.
    let map_proj_a = Projection {
        expr: Expr::MapProjection {
            expr: Box::new(var("a")),
            items: vec![],
        },
        alias: None,
        source_text: None,
    };
    let mut kinds = sample_kinds();
    kinds.advance_clause(&make_with(vec![star, map_proj_a]), |_| false);
    assert!(
        !kinds.cannot_raise(&bin(BinaryOp::Eq, prop("a", "k"), Expr::Int(1))),
        "unaliased map projection `a {{.k}}` alongside `*` must clear `a`'s Element kind"
    );
    assert!(kinds.cannot_raise(&bin(BinaryOp::Eq, prop("r", "k"), Expr::Int(1))));
}

#[test]
fn match_clause_checks_qpp_where_clause_over_qpp_local_elements() {
    let make_qpp_match = |where_clause: Option<Expr>| Clause::Match {
        optional: false,
        match_mode: MatchMode::DifferentRelationships,
        patterns: vec![PathPattern {
            elements: vec![PatternElement::Quantified(QuantifiedPathPattern {
                subpath_variable: None,
                elements: vec![
                    PatternElement::Node(NodePattern {
                        variable: Some(SmallName::from("u")),
                        ..NodePattern::anonymous()
                    }),
                    PatternElement::Relationship(RelPattern {
                        variable: Some(SmallName::from("r")),
                        direction: Direction::Outgoing,
                        ..RelPattern::anonymous()
                    }),
                    PatternElement::Node(NodePattern {
                        variable: Some(SmallName::from("v")),
                        ..NodePattern::anonymous()
                    }),
                ],
                where_clause,
                min: 1,
                max: Some(3),
            })],
            ..PathPattern::default()
        }],
        where_clause: None,
        using_index: vec![],
        using_join: vec![],
        search: None,
    };

    let kinds = BindingKinds::new();
    let safe_qpp = make_qpp_match(Some(bin(BinaryOp::Lt, prop("u", "age"), prop("v", "age"))));
    assert!(kinds.match_clause_cannot_raise(&safe_qpp));

    let fallible_qpp = make_qpp_match(Some(bin(
        BinaryOp::Gt,
        bin(BinaryOp::Add, prop("u", "age"), Expr::Int(1)),
        Expr::Int(0),
    )));
    assert!(!kinds.match_clause_cannot_raise(&fallible_qpp));
}
