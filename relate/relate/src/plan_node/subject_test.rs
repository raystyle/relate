use std::collections::BTreeMap;

use relate_ir::{LabelExpr, RelQuantification};

use super::super::fixtures::{
    compact, comparison, fold_base_node, mixed_node, node, or_node, rel, seeking,
};
use super::super::seek::index_seek;
use super::*;

#[test]
fn scan_subjects_name_their_labels() {
    let labeled = compact(vec![node(Some("n"), &["Person"])], Vec::new());
    assert_eq!(
        match_subject(std::slice::from_ref(&labeled), false, None),
        ("NodeByLabelScan".into(), "(n:Person)".to_string())
    );
    let bare = compact(vec![node(None, &[])], Vec::new());
    assert_eq!(
        match_subject(&[bare], false, None),
        ("AllNodesScan".into(), "()".to_string())
    );
}

#[test]
fn expand_subjects_carry_the_pattern_text_with_bounds() {
    let quantified = compact(
        vec![node(None, &["Person"]), node(None, &["Person"])],
        vec![rel(
            &["KNOWS"],
            RelQuantification::VarLength {
                min: 1,
                max: Some(2),
            },
        )],
    );
    assert_eq!(
        match_subject(std::slice::from_ref(&quantified), false, None),
        (
            "Expand".into(),
            "(:Person)-[:KNOWS*1..2]->(:Person)".to_string()
        )
    );
    let fixed = compact(
        vec![node(Some("a"), &[]), node(Some("b"), &[])],
        vec![rel(&["KNOWS"], RelQuantification::SingleFixed)],
    );
    assert_eq!(
        match_subject(&[fixed], false, None),
        ("Expand".into(), "(a)-[:KNOWS]->(b)".to_string())
    );
    // An open-bounded var-length: `*1..`.
    let open = compact(
        vec![node(Some("a"), &[]), node(Some("b"), &[])],
        vec![rel(
            &["KNOWS"],
            RelQuantification::VarLength { min: 1, max: None },
        )],
    );
    assert_eq!(
        match_subject(&[open], false, None),
        ("Expand".into(), "(a)-[:KNOWS*1..]->(b)".to_string())
    );
}

#[test]
fn optional_matches_wrap_their_operator_prefix() {
    let bare = compact(vec![node(None, &[])], Vec::new());
    assert_eq!(
        match_subject(&[bare], true, None),
        ("Optional(AllNodesScan)".into(), "()".to_string())
    );
    let labeled = compact(vec![node(Some("n"), &["Person"])], Vec::new());
    assert_eq!(
        match_subject(&[labeled], true, None),
        ("Optional(NodeByLabelScan)".into(), "(n:Person)".to_string())
    );
    let expand = compact(
        vec![node(Some("a"), &[]), node(Some("b"), &[])],
        vec![rel(&["KNOWS"], RelQuantification::SingleFixed)],
    );
    assert_eq!(
        match_subject(&[expand], true, None),
        ("Optional(Expand)".into(), "(a)-[:KNOWS]->(b)".to_string())
    );
}

#[test]
fn multi_pattern_matches_join_their_texts() {
    let first = compact(vec![node(Some("a"), &["A"])], Vec::new());
    let second = compact(vec![node(Some("b"), &["B"])], Vec::new());
    assert_eq!(
        match_subject(&[first, second], false, None),
        ("Expand".into(), "(a:A), (b:B)".to_string())
    );
}

#[test]
fn named_paths_and_quantified_groups_render() {
    let mut named = compact(
        vec![node(Some("a"), &[]), node(Some("b"), &[])],
        vec![rel(&["R"], RelQuantification::SingleFixed)],
    );
    named.variable = Some(SmallName::from_name("p"));
    assert_eq!(pattern_text(&named), "p = (a)-[:R]->(b)");
    let mut group = compact(
        vec![node(None, &[]), node(None, &[])],
        vec![rel(&["R"], RelQuantification::SingleFixed)],
    );
    group.elements = vec![
        PatternElement::Node(node(None, &[])),
        PatternElement::Relationship(rel(&["R"], RelQuantification::SingleFixed)),
        PatternElement::Node(node(None, &[])),
    ];
    assert_eq!(pattern_text(&group), "()-[:R]->()");
    // A quantified group renders its bounds: `((a)-[:R]->(b))*1..2`.
    let quantified = PathPattern {
        variable: None,
        subpath_variable: None,
        length_variable: None,
        elements: vec![PatternElement::Quantified(
            relate_ir::QuantifiedPathPattern {
                subpath_variable: None,
                elements: vec![
                    PatternElement::Node(node(Some("a"), &[])),
                    PatternElement::Relationship(rel(&["R"], RelQuantification::SingleFixed)),
                    PatternElement::Node(node(Some("b"), &[])),
                ],
                where_clause: None,
                min: 1,
                max: Some(2),
            },
        )],
        nodes: Vec::new(),
        rels: Vec::new(),
        where_clause: None,
        mode: None,
        selector: None,
        is_shortest_path_function: false,
    };
    assert_eq!(pattern_text(&quantified), "((a)-[:R]->(b))*1..2");
}

/// LABS-661: a quantified element that IS a var-length relationship
/// (implicit boundary nodes — what every `-[r:T*m..n]-` spelling
/// lowers to) renders in the compact spelling, so the plan text is
/// identical for every spelling of the pattern.
#[test]
fn quantified_var_length_renders_in_the_compact_spelling() {
    let quantified = PathPattern {
        variable: Some(SmallName::from_name("p")),
        subpath_variable: None,
        length_variable: None,
        elements: vec![
            PatternElement::Node(node(Some("a"), &["A"])),
            PatternElement::Quantified(relate_ir::QuantifiedPathPattern {
                subpath_variable: None,
                elements: vec![
                    PatternElement::Node(node(None, &[])),
                    // The plain one-hop inner rel (`var_length` false):
                    // the hop bounds live on the quantifier.
                    PatternElement::Relationship(rel(&["R"], RelQuantification::SingleFixed)),
                    PatternElement::Node(node(None, &[])),
                ],
                where_clause: None,
                min: 1,
                max: Some(2),
            }),
            PatternElement::Node(node(None, &["B"])),
        ],
        nodes: Vec::new(),
        rels: Vec::new(),
        where_clause: None,
        mode: None,
        selector: None,
        is_shortest_path_function: false,
    };
    assert_eq!(pattern_text(&quantified), "p = (a:A)-[:R*1..2]->(:B)");
}

/// A multi-element pattern keeps its pattern text after the seek
/// line (ADR-0486) — the hops the fused operator still walks — and
/// the estimate is the seek's own count, where the fused `Expand`
/// offered none.
#[test]
fn a_multi_element_pattern_keeps_its_text_after_the_seek_line() {
    let stats = seeking(&[("User", 10)], &[], &[("User", "age", 5)], BTreeMap::new());
    let patterns = [compact(
        vec![node(Some("n"), &["User"]), node(Some("m"), &["User"])],
        vec![rel(&["LINKS"], RelQuantification::SingleFixed)],
    )];
    let where_age = comparison("n", "age", relate_ir::BinaryOp::Gt, relate_ir::Expr::Int(5));
    let seek =
        index_seek(&patterns, Some(&where_age), &stats).expect("the start element's window serves");
    assert_eq!(
        match_subject(&patterns, false, Some(&seek)),
        (
            "NodeIndexSeekByRange".into(),
            "RANGE INDEX n:User(age) WHERE age > 5, (n:User)-[:LINKS]->(m:User)".to_string()
        )
    );
    assert_eq!(seek.rows, Some(5), "the seek's own count");
    // An OPTIONAL MATCH wraps the seek's name the fused form's way.
    assert_eq!(
        match_subject(&patterns, true, Some(&seek)).0,
        "Optional(NodeIndexSeekByRange)"
    );
}

/// The one-label accept set is the funnel's keyed set: the shapes
/// [`NodePattern::label_scan`] classifies as keyed on the retained
/// list answer their one label — the exact conjunctions, the mixed
/// base's positive label, the fold's base — while a two-label base,
/// a bare negation, and a bare `Or` over no base answer none.
#[test]
fn single_scan_label_accepts_the_funnel_keyed_shapes() {
    let label_of =
        |pattern: &NodePattern| single_scan_label(pattern).map(|label| label.to_string());
    assert_eq!(
        label_of(&node(Some("c"), &["Cell"])),
        Some("Cell".to_string()),
        "an exact single label"
    );
    assert_eq!(
        label_of(&mixed_node(Some("c"), "Cell", "Symbol")),
        Some("Cell".to_string()),
        "a mixed base keys its positive label"
    );
    assert_eq!(
        label_of(&fold_base_node(Some("p"), "C", &["A", "B"])),
        Some("C".to_string()),
        "the fold's base carries the scan"
    );
    assert_eq!(
        label_of(&node(Some("c"), &["Cell", "Wall"])),
        None,
        "two retained labels decline at the one-label binding"
    );
    let mut bare_negation = node(Some("c"), &[]);
    bare_negation.label_expr = Some(LabelExpr::Not(Box::new(LabelExpr::Label(
        SmallName::from_name("Symbol"),
    ))));
    assert_eq!(
        label_of(&bare_negation),
        None,
        "a bare negation keys no population"
    );
    assert_eq!(
        label_of(&or_node(Some("p"), &["A", "B"])),
        None,
        "a bare Or over no base is the arms view's, never one label's"
    );
}

/// A mixed base's seek narrates the seek's name, never the fused
/// `NodeByLabelScan` that overstated the superset scan — the WHERE
/// form's own narration for the same requirement; without a
/// predicate to seek on, the mixed shape keeps the fused fallback.
#[test]
fn a_mixed_base_seeks_rather_than_scans_its_fused_name() {
    let stats = seeking(&[("Cell", 40)], &[("Cell", "id", 1)], &[], BTreeMap::new());
    let mut mixed = mixed_node(Some("c"), "Cell", "Symbol");
    mixed.properties = Some(Expr::Map(vec![("id".to_string(), Expr::Int(7))]));
    let patterns = [compact(vec![mixed], Vec::new())];
    let seek = index_seek(&patterns, None, &stats).expect("the base's indexed pair seeks");
    assert_eq!(
        match_subject(&patterns, false, Some(&seek)),
        (
            "NodeIndexSeek".into(),
            "RANGE INDEX c:Cell(id) WHERE id = 7".to_string()
        )
    );
    assert_eq!(
        match_subject(&patterns, false, None),
        ("NodeByLabelScan".into(), "(c:Cell)".to_string())
    );
}
