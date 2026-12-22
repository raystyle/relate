use super::*;

#[test]
fn set_and_remove_item_kinds() {
    let stmt = parse(
        "MATCH (n) SET n.a = 1, n = {a: 2}, n += {b: 3}, n:L, n IS M, labels(n) += ['K'], n[k] = 4",
    )
    .unwrap();
    let Clause::Set(sc) = &stmt.clauses[1] else {
        panic!("expected SET");
    };
    assert!(matches!(
        &sc.items[0].kind,
        SetItemKind::Property { target, .. } if target.static_property() == Some(&SmallName::from_name("a"))
    ));
    assert!(matches!(
        &sc.items[1].kind,
        SetItemKind::Variable {
            op: VariableSetOp::Assign,
            ..
        }
    ));
    assert!(matches!(
        &sc.items[2].kind,
        SetItemKind::Variable {
            op: VariableSetOp::Merge,
            ..
        }
    ));
    assert!(matches!(
        &sc.items[3].kind,
        SetItemKind::Labels(LabelSet {
            syntax: LabelSetSyntax::Colon,
            ..
        })
    ));
    assert!(matches!(
        &sc.items[4].kind,
        SetItemKind::Labels(LabelSet {
            syntax: LabelSetSyntax::Is,
            ..
        })
    ));
    assert!(matches!(
        &sc.items[5].kind,
        SetItemKind::LabelsFunction {
            op: LabelsFunctionOp::Extend,
            ..
        }
    ));
    assert!(matches!(
        &sc.items[6].kind,
        SetItemKind::Property { target, .. } if target.dynamic_key().is_some()
    ));

    let stmt = parse("MATCH (n) REMOVE n.a, n[k], n:L, n IS M").unwrap();
    let Clause::Remove(rc) = &stmt.clauses[1] else {
        panic!("expected REMOVE");
    };
    assert!(matches!(
        &rc.items[0].kind,
        RemoveItemKind::Property(p) if p.static_property() == Some(&SmallName::from_name("a"))
    ));
    assert!(matches!(
        &rc.items[1].kind,
        RemoveItemKind::Property(p) if p.dynamic_key().is_some()
    ));
    assert!(matches!(
        &rc.items[2].kind,
        RemoveItemKind::Labels(LabelSet {
            syntax: LabelSetSyntax::Colon,
            ..
        })
    ));
    assert!(matches!(
        &rc.items[3].kind,
        RemoveItemKind::Labels(LabelSet {
            syntax: LabelSetSyntax::Is,
            ..
        })
    ));
}

#[test]
fn subscript_forms() {
    let stmt = parse("RETURN xs[0], xs[1..3], xs[1..], xs[..3]").unwrap();
    let Clause::Return(rc) = &stmt.clauses[0] else {
        panic!("expected RETURN");
    };
    assert!(matches!(
        &rc.items[0].expr.kind,
        ExprKind::Subscript(s) if matches!(s.kind, SubscriptKind::Index(_))
    ));
    assert!(matches!(
        &rc.items[1].expr.kind,
        ExprKind::Subscript(s) if matches!(s.kind, SubscriptKind::Slice { from: Some(_), to: Some(_) })
    ));
    assert!(matches!(
        &rc.items[2].expr.kind,
        ExprKind::Subscript(s) if matches!(s.kind, SubscriptKind::Slice { from: Some(_), to: None })
    ));
    assert!(matches!(
        &rc.items[3].expr.kind,
        ExprKind::Subscript(s) if matches!(s.kind, SubscriptKind::Slice { from: None, to: Some(_) })
    ));
}

#[test]
fn pattern_element_forms() {
    let stmt = parse("MATCH (a)-[]->(b {})-[*2..4]->(c $p) RETURN a").unwrap();
    let Clause::Match(mc) = &stmt.clauses[0] else {
        panic!("expected MATCH");
    };
    let els = &mc.pattern[0].elements;
    let PatternElement::Node(a) = &els[0] else {
        panic!()
    };
    let PatternElement::Relationship(r0) = &els[1] else {
        panic!()
    };
    let PatternElement::Node(b) = &els[2] else {
        panic!()
    };
    let PatternElement::Relationship(r1) = &els[3] else {
        panic!()
    };
    let PatternElement::Node(c) = &els[4] else {
        panic!()
    };
    assert_eq!(a.properties, PatternProperties::None);
    assert!(!a.properties.is_present());
    assert_eq!(r0.length, RelLength::Single);
    assert_eq!(r0.length.min(), None);
    assert_eq!(r0.length.max(), None);
    assert!(matches!(&b.properties, PatternProperties::Map(m) if m.is_empty()));
    assert!(b.properties.is_present());
    assert!(matches!(
        r1.length,
        RelLength::VarLen {
            min: 2,
            max: Some(4),
            ..
        }
    ));
    assert_eq!(r1.length.min(), Some(2));
    assert_eq!(r1.length.max(), Some(4));
    assert!(!r1.length.is_unbounded());
    assert!(matches!(&c.properties, PatternProperties::Param(_)));
    assert!(c.properties.is_present());

    let stmt2 = parse("MATCH (a)-[:R]->+(d {x: 1}) RETURN a").unwrap();
    let Clause::Match(mc2) = &stmt2.clauses[0] else {
        panic!("expected MATCH");
    };
    let PatternElement::Relationship(r2) = &mc2.pattern[0].elements[1] else {
        panic!()
    };
    let PatternElement::Node(d) = &mc2.pattern[0].elements[2] else {
        panic!()
    };
    assert_eq!(r2.length, RelLength::Quantified { min: 1, max: None });
    assert_eq!(r2.length.min(), Some(1));
    assert_eq!(r2.length.max(), None);
    assert!(r2.length.is_unbounded());
    assert!(matches!(&d.properties, PatternProperties::Map(m) if m.len() == 1));
}

#[test]
fn show_yield_lists() {
    let Clause::ShowFunctions(f0) = &parse("SHOW FUNCTIONS").unwrap().clauses[0] else {
        panic!()
    };
    let Clause::ShowFunctions(f1) = &parse("SHOW FUNCTIONS YIELD *").unwrap().clauses[0] else {
        panic!()
    };
    let Clause::ShowFunctions(f2) = &parse("SHOW FUNCTIONS YIELD name AS n").unwrap().clauses[0]
    else {
        panic!()
    };
    assert_eq!(f0.yields, YieldList::Default);
    assert!(!f0.yields.present());
    assert_eq!(f1.yields, YieldList::Star);
    assert!(f1.yields.present());
    assert!(matches!(&f2.yields, YieldList::Named(items) if items.len() == 1));
    assert_eq!(f2.yields.mode(), YieldMode::Named);
}

#[test]
fn quantifier_spellings() {
    for (kw, expected) in [
        ("ALL", QuantifierKind::All),
        ("any", QuantifierKind::Any),
        ("None", QuantifierKind::None),
        ("SINGLE", QuantifierKind::Single),
    ] {
        let q = format!("RETURN {kw}(x IN [1, 2] WHERE x > 0)");
        let Clause::Return(rc) = &parse(&q).unwrap().clauses[0] else {
            panic!()
        };
        let ExprKind::Quantifier(qe) = &rc.items[0].expr.kind else {
            panic!()
        };
        assert_eq!(qe.quantifier, expected);
        assert_eq!(qe.quantifier.as_str(), kw.to_ascii_lowercase());
    }
}
