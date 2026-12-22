//! The pattern-model pins: the retained-list family
//! (`types_are_complete_filter`, `type_expr_is_single_static_type`,
//! `has_static_labels`) over the `rel`/node fixtures, and the node's
//! label predicates — the seek/exact split and the one `label_scan`
//! classification with the exactness predicate beside it (the merged
//! exact-set pin). The `LabelExpr` leaf fixtures come from the shared
//! `label_expr_fixtures` kit, the one spelling this suite and
//! `label_expr`'s own suite build their subjects from.

use super::super::label_expr_fixtures::{dynamic, label};
use super::{
    LabelExpr, LabelScanShape, NodePattern, PathPattern, PatternElement, QuantifiedPathPattern,
    RelPattern, RelQuantification, SmallName,
};

fn node(labels: &[&str], label_expr: Option<LabelExpr>) -> super::NodePattern {
    let mut np = super::NodePattern::anonymous();
    np.labels = labels
        .iter()
        .map(|name| relate_names::unresolved(SmallName::from_name(name)))
        .collect();
    np.label_expr = label_expr;
    np
}

fn rel(types: &[&str], type_expr: Option<LabelExpr>) -> RelPattern {
    RelPattern {
        types: types
            .iter()
            .map(|name| relate_names::unresolved(SmallName::from_name(name)))
            .collect(),
        type_expr,
        ..RelPattern::anonymous()
    }
}

/// The `types` list is the complete filter for an absent expression
/// (the untyped hop included) and for an expression spelling exactly
/// the non-empty list; an empty `Or` (matches nothing), a negation, or
/// a list the expression does not spell is not.
#[test]
fn types_are_the_complete_filter_only_when_the_list_says_all_of_it() {
    assert!(rel(&[], None).types_are_complete_filter());
    assert!(rel(&["A"], None).types_are_complete_filter());
    assert!(rel(&["A"], Some(label("A"))).types_are_complete_filter());
    assert!(rel(
        &["A", "B"],
        Some(LabelExpr::Or(vec![label("A"), label("B")]))
    )
    .types_are_complete_filter());
    assert!(!rel(&[], Some(LabelExpr::Or(Vec::new()))).types_are_complete_filter());
    assert!(!rel(&["A"], Some(LabelExpr::Not(Box::new(label("A"))))).types_are_complete_filter());
    assert!(!rel(&["A"], Some(label("B"))).types_are_complete_filter());
    assert!(!rel(&[], Some(LabelExpr::Wildcard)).types_are_complete_filter());
}

/// `has_static_labels` is the derivation's criterion on the node:
/// no expression answers true, the derivation's shapes answer true
/// (the vocabulary table for the shapes lives in
/// `label_expr`'s tests), everything else false.
#[test]
fn has_static_labels_is_the_nodes_derivation_criterion() {
    let mut np = super::NodePattern::anonymous();
    assert!(np.has_static_labels(), "no expression: no requirement");
    np.label_expr = Some(label("A"));
    assert!(np.has_static_labels());
    np.label_expr = Some(LabelExpr::And(vec![
        LabelExpr::And(vec![label("A"), label("B")]),
        label("C"),
    ]));
    assert!(np.has_static_labels(), "a grouped conjunction is static");
    np.label_expr = Some(LabelExpr::Or(vec![label("A"), label("B")]));
    assert!(!np.has_static_labels());
}

/// The predicate split: the retained list keys a seek population
/// whenever it is non-empty; it serves the requirement by name only
/// when it is the whole requirement — no expression, or a static
/// conjunction it spells. The mixed rows are the split: a base the
/// exact predicate declines and the seek predicate takes, with
/// exactness (`has_static_labels`) false beside it.
#[test]
fn the_seek_predicate_and_the_exact_predicate_split_on_the_mixed_rows() {
    let rows: Vec<(super::NodePattern, bool, bool, bool)> = vec![
        (node(&[], None), false, true, true),
        (node(&["A"], None), true, true, true),
        (
            node(
                &["A", "B"],
                Some(LabelExpr::And(vec![label("A"), label("B")])),
            ),
            true,
            true,
            true,
        ),
        // A stale empty pairing a producer left behind: neither
        // predicate takes it (the expression's own shape stays
        // exact).
        (
            node(&[], Some(LabelExpr::And(vec![label("A"), label("B")]))),
            false,
            false,
            true,
        ),
        // The issue's shape and the disjunct-beside-leaf spelling: a
        // positive base keys a seek, never a by-name serve, and
        // never exactness.
        (
            node(
                &["Cell"],
                Some(LabelExpr::And(vec![
                    label("Cell"),
                    LabelExpr::Not(Box::new(label("Symbol"))),
                ])),
            ),
            true,
            false,
            false,
        ),
        (
            node(
                &["C"],
                Some(LabelExpr::And(vec![
                    LabelExpr::Or(vec![label("A"), label("B")]),
                    label("C"),
                ])),
            ),
            true,
            false,
            false,
        ),
        // Bare negation and disjunction: no base, no seek.
        (
            node(&[], Some(LabelExpr::Not(Box::new(label("Symbol"))))),
            false,
            false,
            false,
        ),
        (
            node(&[], Some(LabelExpr::Or(vec![label("A"), label("B")]))),
            false,
            false,
            false,
        ),
    ];
    for (np, keys_seek, serves_by_name, exact) in rows {
        assert_eq!(
            np.labels_key_a_seek_population(),
            keys_seek,
            "{np:?}: the superset seek predicate"
        );
        assert_eq!(
            np.labels_serve_by_name(),
            serves_by_name,
            "{np:?}: the exact by-name predicate"
        );
        assert_eq!(
            np.has_static_labels(),
            exact,
            "{np:?}: exactness stays its own predicate"
        );
    }
}

/// The one `label_scan` classification, the exactness predicate
/// beside it — the merged exact-set pin: the exact conjunction shapes
/// take the Exact arm, a fold shape keeps the Disjunction arm whether
/// its base is populated or not (the per-arm intersection answering
/// exactly where a base-keyed superset scan would not), the residual
/// mixed shape's non-empty base claims the Superset arm as a scan the
/// per-candidate check narrows, and every shape with no population
/// and no fold takes the all-nodes tail. `scan_answers_exactly` is
/// the exact set — every Exact row and every Disjunction row, never a
/// Superset or All row — so a capped caller (the kernels' gate, the
/// funnel's capped count) must not size a side by those scans'
/// lengths.
#[test]
fn label_scan_classifies_each_shape_once() {
    let shape = |np: &super::NodePattern| match np.label_scan() {
        LabelScanShape::Exact => "exact",
        LabelScanShape::Superset => "superset",
        LabelScanShape::Disjunction(_) => "disjunction",
        LabelScanShape::All => "all",
    };
    let rows: Vec<(super::NodePattern, &str, bool)> = vec![
        // The untyped node keeps the exact arm over an empty list —
        // the both-empty decline inside the lookup.
        (node(&[], None), "exact", true),
        (node(&["A"], None), "exact", true),
        (
            node(
                &["A", "B"],
                Some(LabelExpr::And(vec![label("A"), label("B")])),
            ),
            "exact",
            true,
        ),
        // A stale empty pairing a producer left behind: no population
        // keys a scan, and the list never serves the requirement by
        // name.
        (
            node(&[], Some(LabelExpr::And(vec![label("A"), label("B")]))),
            "all",
            false,
        ),
        // The residual mixed shape: a non-foldable expression's
        // non-empty base claims the superset arm — a scan whose
        // length says nothing about the match count.
        (
            node(
                &["Cell"],
                Some(LabelExpr::And(vec![
                    label("Cell"),
                    LabelExpr::Not(Box::new(label("Symbol"))),
                ])),
            ),
            "superset",
            false,
        ),
        // The fold shapes (LABS-1083, both spellings, base populated
        // or not): the Disjunction arm answers per arm, exactly.
        (
            node(
                &["C"],
                Some(LabelExpr::And(vec![
                    LabelExpr::Or(vec![label("A"), label("B")]),
                    label("C"),
                ])),
            ),
            "disjunction",
            true,
        ),
        (
            node(
                &["C"],
                Some(LabelExpr::And(vec![
                    label("C"),
                    LabelExpr::Or(vec![label("A"), label("B")]),
                ])),
            ),
            "disjunction",
            true,
        ),
        (
            node(
                &[],
                Some(LabelExpr::And(vec![
                    label("C"),
                    LabelExpr::Or(vec![label("A"), label("B")]),
                ])),
            ),
            "disjunction",
            true,
        ),
        (
            node(&[], Some(LabelExpr::Or(vec![label("A"), label("B")]))),
            "disjunction",
            true,
        ),
        // No population, no fold: the all-nodes tail.
        (
            node(&[], Some(LabelExpr::Not(Box::new(label("Symbol"))))),
            "all",
            false,
        ),
        (node(&[], Some(LabelExpr::Wildcard)), "all", false),
        (node(&[], Some(dynamic())), "all", false),
    ];
    for (np, want, exact) in rows {
        assert_eq!(shape(&np), want, "{np:?}");
        assert_eq!(
            np.scan_answers_exactly(),
            exact,
            "{np:?}: the exact set, never the scan classification"
        );
    }
}

/// The single-type predicate's spec: the retained `types` list
/// serves an absent expression (untyped — every type) and a single
/// label the one-entry list spells, cross-checked against the list
/// (`type_expr_is_static_types`); every other expression — a
/// disjunction the kernel's disjunction-list reads do serve, but
/// not this predicate; a conjunction, which no list spells; a
/// negation; a wildcard; a label the list does not mirror — keeps
/// the walker's own evaluation.
#[test]
fn the_types_list_serves_a_single_static_type_only() {
    assert!(rel(&[], None).type_expr_is_single_static_type());
    assert!(rel(&["A"], Some(label("A"))).type_expr_is_single_static_type());
    assert!(!rel(&[], Some(label("A"))).type_expr_is_single_static_type());
    assert!(!rel(&["A", "B"], Some(label("A"))).type_expr_is_single_static_type());
    assert!(!rel(&["A"], Some(label("B"))).type_expr_is_single_static_type());
    assert!(!rel(
        &["A", "B"],
        Some(LabelExpr::Or(vec![label("A"), label("B")]))
    )
    .type_expr_is_single_static_type());
    assert!(
        !rel(&["A"], Some(LabelExpr::And(vec![label("A"), label("B")])))
            .type_expr_is_single_static_type()
    );
    assert!(
        !rel(&["A"], Some(LabelExpr::Not(Box::new(label("A"))))).type_expr_is_single_static_type()
    );
    assert!(!rel(&["A"], Some(LabelExpr::Wildcard)).type_expr_is_single_static_type());
}

#[test]
fn rel_quantification_governs_single_hop_and_pattern_gates() {
    let with_q = |quantification| RelPattern {
        quantification,
        ..RelPattern::anonymous()
    };
    assert!(with_q(RelQuantification::SingleFixed).is_single_fixed_hop());
    assert!(with_q(RelQuantification::PostfixQuantified).is_single_fixed_hop());
    assert!(!with_q(RelQuantification::VarLength {
        min: 1,
        max: Some(1),
    })
    .is_single_fixed_hop());
    assert!(!with_q(RelQuantification::PostfixVarLength {
        min: 1,
        max: Some(1),
    })
    .is_single_fixed_hop());

    let qpp_with = |quantification| QuantifiedPathPattern {
        subpath_variable: None,
        elements: vec![
            PatternElement::Node(NodePattern::anonymous()),
            PatternElement::Relationship(with_q(quantification)),
            PatternElement::Node(NodePattern::anonymous()),
        ],
        where_clause: None,
        min: 1,
        max: Some(2),
    };
    assert!(qpp_with(RelQuantification::SingleFixed)
        .implicit_var_length_rel()
        .is_some());
    assert!(qpp_with(RelQuantification::PostfixQuantified)
        .implicit_var_length_rel()
        .is_some());
    assert!(qpp_with(RelQuantification::VarLength {
        min: 1,
        max: Some(2),
    })
    .implicit_var_length_rel()
    .is_none());
    assert!(qpp_with(RelQuantification::PostfixVarLength {
        min: 1,
        max: Some(2),
    })
    .implicit_var_length_rel()
    .is_none());

    let compact_with = |quantification| {
        let r = with_q(quantification);
        PathPattern {
            nodes: vec![NodePattern::anonymous(), NodePattern::anonymous()],
            rels: vec![r.clone()],
            elements: vec![
                PatternElement::Node(NodePattern::anonymous()),
                PatternElement::Relationship(r),
                PatternElement::Node(NodePattern::anonymous()),
            ],
            ..PathPattern::default()
        }
    };
    assert!(compact_with(RelQuantification::SingleFixed).has_compact_alternating_elements());
    assert!(compact_with(RelQuantification::VarLength {
        min: 1,
        max: Some(2),
    })
    .has_compact_alternating_elements());
    assert!(!compact_with(RelQuantification::PostfixVarLength {
        min: 1,
        max: Some(2),
    })
    .has_compact_alternating_elements());
    assert!(!compact_with(RelQuantification::PostfixQuantified).has_compact_alternating_elements());

    assert!(NodePattern::anonymous().is_anonymous());
    assert!(!node(&["A"], None).is_anonymous());

    assert!(!PatternElement::Node(NodePattern::anonymous()).unrolls());
    assert!(!PatternElement::Relationship(with_q(RelQuantification::SingleFixed)).unrolls());
    assert!(!PatternElement::Relationship(with_q(RelQuantification::PostfixQuantified)).unrolls());
    assert!(
        PatternElement::Relationship(with_q(RelQuantification::VarLength {
            min: 1,
            max: Some(2),
        }))
        .unrolls()
    );
    assert!(
        PatternElement::Relationship(with_q(RelQuantification::PostfixVarLength {
            min: 1,
            max: None
        }))
        .unrolls()
    );
    assert!(PatternElement::Quantified(qpp_with(RelQuantification::SingleFixed)).unrolls());

    assert!(with_q(RelQuantification::SingleFixed).is_plain_one_hop());
    assert!(with_q(RelQuantification::SingleFixed).is_unpredicated_single_hop());
    assert!(!with_q(RelQuantification::PostfixQuantified).is_plain_one_hop());
    assert!(with_q(RelQuantification::PostfixQuantified).is_unpredicated_single_hop());
    assert!(!with_q(RelQuantification::VarLength {
        min: 1,
        max: Some(1),
    })
    .is_plain_one_hop());

    let lifted = with_q(RelQuantification::PostfixVarLength {
        min: 2,
        max: Some(4),
    })
    .to_quantified_group()
    .expect("postfix var-length lifts");
    assert_eq!((lifted.min, lifted.max), (2, Some(4)));
    assert_eq!(
        lifted.implicit_var_length_rel().map(|r| r.quantification),
        Some(RelQuantification::PostfixQuantified)
    );
    assert!(with_q(RelQuantification::SingleFixed)
        .to_quantified_group()
        .is_none());

    assert!(compact_with(RelQuantification::SingleFixed).all_rels_plain_single());
    assert!(!compact_with(RelQuantification::VarLength {
        min: 1,
        max: Some(2),
    })
    .all_rels_plain_single());
    assert!(!compact_with(RelQuantification::PostfixVarLength {
        min: 1,
        max: Some(2),
    })
    .all_rels_plain_single());
    assert!(!compact_with(RelQuantification::PostfixQuantified).all_rels_plain_single());

    let named_var = RelPattern {
        variable: Some(SmallName::from_name("r")),
        quantification: RelQuantification::VarLength { min: 1, max: None },
        ..RelPattern::anonymous()
    };
    assert!(named_var.names_var_length());
    assert!(!with_q(RelQuantification::VarLength { min: 1, max: None }).names_var_length());
    assert!(!RelPattern {
        variable: Some(SmallName::from_name("r")),
        ..RelPattern::anonymous()
    }
    .names_var_length());
    let path_with_named_var = PathPattern {
        rels: vec![named_var],
        ..PathPattern::default()
    };
    assert!(path_with_named_var.has_named_var_length_rel());
    assert!(!compact_with(RelQuantification::SingleFixed).has_named_var_length_rel());

    assert!(!qpp_with(RelQuantification::SingleFixed).is_unbounded());
    let mut open_qpp = qpp_with(RelQuantification::SingleFixed);
    open_qpp.max = None;
    assert!(open_qpp.is_unbounded());
}

#[test]
fn single_label_single_prop_matches_only_single_label_and_single_map_property() {
    let mut np = node(&["A"], None);
    assert_eq!(np.single_label_single_prop(), None);

    np.properties = Some(super::Expr::Map(vec![(
        "k".to_string(),
        super::Expr::Int(42),
    )]));
    let (label, k, expr) = np.single_label_single_prop().unwrap();
    label.with_str(|s| assert_eq!(s, "A"));
    assert_eq!(k, "k");
    assert_eq!(expr, &super::Expr::Int(42));

    // Multiple properties
    np.properties = Some(super::Expr::Map(vec![
        ("k".to_string(), super::Expr::Int(42)),
        ("k2".to_string(), super::Expr::Int(43)),
    ]));
    assert_eq!(np.single_label_single_prop(), None);

    // Zero properties
    np.properties = Some(super::Expr::Map(vec![]));
    assert_eq!(np.single_label_single_prop(), None);

    // Multiple labels
    let mut np2 = node(&["A", "B"], None);
    np2.properties = Some(super::Expr::Map(vec![(
        "k".to_string(),
        super::Expr::Int(42),
    )]));
    assert_eq!(np2.single_label_single_prop(), None);

    // Zero labels
    let mut np3 = node(&[], None);
    np3.properties = Some(super::Expr::Map(vec![(
        "k".to_string(),
        super::Expr::Int(42),
    )]));
    assert_eq!(np3.single_label_single_prop(), None);
}
