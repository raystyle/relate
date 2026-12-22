//! The constraint-definition concern's tests (ADR-0667, on the
//! published model since ADR-0744 §4): the `key`/`unique` flags —
//! which the decode turns into named constraint entries — and the
//! explicit `KEY`/`UNIQUE` objects compile through one uniform
//! constraint-entry pass into named standalone definitions over the
//! resolved names, `EXISTS` compiles into the declarations' `NOT
//! NULL`, a dropped element's definitions stay aimed at the label, and
//! the loud failures name the owner and the construct. Split from the
//! converter's test module so the definitions' tests sit beside their
//! subject.

use super::*;

/// One expected standalone constraint definition.
fn expected_constraint(
    name: Option<&str>,
    owner: &str,
    is_edge: bool,
    properties: &[&str],
    kind: GraphTypeConstraintVerb,
    implies: bool,
) -> GraphTypeConstraintSpec {
    GraphTypeConstraintSpec {
        name: name.map(SmallName::from_name),
        target: label_ref(owner, implies),
        is_edge,
        properties: properties.iter().map(|p| SmallName::from_name(p)).collect(),
        kind,
        property_type: None,
        options: OptionsForm::Absent,
    }
}

/// An `EXISTS` constraint object makes its property required exactly as
/// the `must_exist` flag does — the decode turns both into `EXISTS`
/// entries: the declaration is `NOT NULL`, and no standalone existence
/// constraint is emitted.
#[test]
fn exists_constraints_require_their_properties() {
    let doc = node_doc(
        json!({"a": {"type": "STRING"}, "b": {"type": "ANY"}}),
        json!({"a_exists": {"type": "EXISTS", "properties": ["a"]},
               "b_exists": {"type": "EXISTS", "properties": ["b"]}}),
    );
    let mapping = to_graph_type_body(&doc).expect("converts");
    assert_eq!(
        mapping.body.node_types[0].properties,
        [
            not_null_property("a", PredefinedKind::String),
            not_null_property("b", PredefinedKind::Any),
        ]
    );
    assert!(mapping.body.constraints.is_empty());
    assert_eq!(
        rendered(&mapping.skipped),
        [row(
            "N",
            Some("b"),
            "NOT_REPRESENTABLE_TYPE",
            "untyped property N.b (not representable)"
        )]
    );
}

/// An `EXISTS` constraint covering several properties, or naming a
/// property the owner does not declare, is refused by the library's
/// core validation before the converter runs (ADR-0744 §4 adopts the
/// core set): the parse fails with the library's row naming the
/// constraint — the old apply-time `Mapping` refusals for these shapes
/// are the validation's now.
#[test]
fn exists_constraints_are_single_property_and_resolvable() {
    for (what, constraints, needle) in [
        (
            "a multi-property EXISTS",
            serde_json::json!({"multi": {"type": "EXISTS", "properties": ["a", "b"]}}),
            "Node existence constraint 'multi' must have exactly one property.",
        ),
        (
            "an unknown EXISTS property",
            serde_json::json!({"ghost": {"type": "EXISTS", "properties": ["missing"]}}),
            "Missing property with id 'missing' for node constraint 'ghost'",
        ),
    ] {
        let document = serde_json::json!({
            "schema": crate::spec::PINNED_SCHEMA_URI,
            "version": "1",
            "id": "test",
            "nodes": {"N": {"label": "N", "properties": {
                "a": {"type": "STRING"}, "b": {"type": "STRING"},
            }, "constraints": constraints}},
        })
        .to_string();
        let err = crate::parse_ontology_document(document.as_bytes())
            .err()
            .map(|err| err.to_string())
            .unwrap_or_else(|| panic!("{what}: refused at the parse"));
        assert!(err.contains(needle), "{what}: {err}");
    }
}

/// The backstop arms the core screen front-runs — an empty constraint
/// property list, a dangling constraint property reference, a
/// multi-property `EXISTS`, an endpoint naming no node entry: a model
/// that reaches the converter without the core screen (a hand-built
/// model, the one construction that path represents) still meets the
/// loud `Mapping` refusals, never a silent drop.
#[test]
fn the_converter_arms_stay_loud_behind_the_core_screen() {
    use crate::{
        Constraint, ConstraintType, IndexMap, Labels, Node, Property, Relationship,
        RelationshipTarget,
    };
    let node = |properties: &[&str], constraints: IndexMap<String, Constraint>| Node {
        label: Some("N".to_owned()),
        labels: Labels {
            identifier: Some("N".to_owned()),
            ..Default::default()
        },
        properties: properties
            .iter()
            .map(|id| ((*id).to_owned(), Property::default()))
            .collect(),
        constraints,
        ..Default::default()
    };
    let constraint = |kind, properties: &[&str]| Constraint {
        r#type: kind,
        properties: properties.iter().map(|p| (*p).to_owned()).collect(),
        extensions: Default::default(),
        name: None,
    };
    let model = |node| crate::GraphModel {
        nodes: IndexMap::from([("n".to_owned(), node)]),
        ..Default::default()
    };
    // Each case carries its own needle: the expected refusal sentence
    // rides with the document that produces it, in the shape the sibling
    // tables in this file use.
    let cases: Vec<(&str, crate::GraphModel, &str)> = vec![
        (
            "an empty property list",
            model(node(
                &["a"],
                IndexMap::from([("c".to_owned(), constraint(ConstraintType::Key, &[]))]),
            )),
            "lists no properties",
        ),
        (
            "a dangling property reference",
            model(node(
                &["a"],
                IndexMap::from([(
                    "c".to_owned(),
                    constraint(ConstraintType::Unique, &["ghost"]),
                )]),
            )),
            "references unknown property 'ghost'.",
        ),
        (
            "a multi-property EXISTS",
            model(node(
                &["a", "b"],
                IndexMap::from([(
                    "c".to_owned(),
                    constraint(ConstraintType::Exists, &["a", "b"]),
                )]),
            )),
            "existence constraint covering multiple properties",
        ),
        (
            "an unknown endpoint node",
            crate::GraphModel {
                nodes: IndexMap::from([("n".to_owned(), node(&["a"], IndexMap::new()))]),
                relationships: IndexMap::from([(
                    "r".to_owned(),
                    Relationship {
                        r#type: "R".to_owned(),
                        from: RelationshipTarget {
                            node: "Missing".to_owned(),
                            ..Default::default()
                        },
                        to: RelationshipTarget {
                            node: String::new(),
                            ..Default::default()
                        },
                        properties: IndexMap::new(),
                        constraints: IndexMap::new(),
                        extensions: Default::default(),
                        description: String::new(),
                        aliases: Vec::new(),
                        reference: String::new(),
                    },
                )]),
                ..Default::default()
            },
            "references unknown 'from' node 'Missing'.",
        ),
    ];
    for (what, doc, expected) in cases {
        let err = to_graph_type_body(&doc)
            .err()
            .map(|err| err.to_string())
            .unwrap_or_else(|| panic!("{what}: the backstop arm stays loud"));
        assert!(err.contains(expected), "{what}: {err}");
    }
}

/// A node whose content is all unrepresentable is dropped with a skip
/// report, and its constraints stay as definitions on the label —
/// aimed without implying a declared node type.
#[test]
fn an_element_with_no_representable_content_is_dropped_keeping_constraints() {
    let doc = doc(r#","nodes":{"Empty":{"label":"Empty",
             "properties":{"id":{"type":"ANY"}},
             "constraints":{"id_key":{"type":"KEY","properties":["id"]}}}}"#);
    let mapping = to_graph_type_body(&doc).expect("converts");
    assert!(mapping.body.node_types.is_empty());
    assert!(rendered(&mapping.skipped).contains(&row(
        "Empty",
        None,
        "EMPTY_ELEMENT",
        "element type Empty has no representable content"
    )));
    assert_eq!(
        mapping.body.constraints,
        vec![expected_constraint(
            None,
            "Empty",
            false,
            &["id"],
            GraphTypeConstraintVerb::Key,
            false,
        )]
    );
}

/// A dropped legacy member derives no constraint (ADR-0667): the
/// codec's drop rule — pinned in its own tests, the canonical form
/// carries no trace of the unknown member — leaves the conversion
/// nothing to read: the property declares without `NOT NULL`, and no
/// constraint is derived from it. The stored-document reader (the
/// drop-policy path; the typed path's schema gate refuses unknown
/// members instead) builds the model here.
#[test]
fn a_dropped_legacy_member_derives_no_constraint() {
    let document = crate::tests::document(
        "legacy",
        r#","nodes":{"n":{"label":"N","properties":{"id":{"type":"STRING","mustExist":true}}}}"#,
    );
    let doc = crate::parse_stored_ontology_document(document.as_bytes())
        .expect("the stored-document reader drops the unknown member");
    let mapping = to_graph_type_body(&doc).expect("the conversion carries nothing of it");
    assert_eq!(
        mapping.body.node_types[0].properties[0].value_type,
        TypeExpr::Predefined {
            kind: PredefinedKind::String,
            not_null: false,
        }
    );
    assert!(mapping.body.constraints.is_empty());
    assert!(mapping.skipped.is_empty());
}

/// `key`/`unique` flags and `KEY`/`UNIQUE` objects compile through one
/// uniform constraint-entry pass (the decode expands the flags into
/// entries with the library's generated names —
/// `<property>_<label>_<kind>`): the document's explicit entries first
/// in document order, keeping their own names, then the derived ones
/// in property order with the generated names; a multi-property body
/// names its properties sorted by resolved name.
#[test]
fn flags_and_constraint_objects_become_named_definitions() {
    let doc = doc(r#","nodes":{"N":{"label":"N",
             "properties":{
                 "a":{"type":"STRING"},
                 "zeta":{"type":"STRING","unique":true},
                 "id":{"type":"STRING","key":true}},
             "constraints":{
                 "n_ba":{"type":"KEY","properties":["a","zeta"],"name":"n_ba"},
                 "n_a":{"type":"UNIQUE","properties":["a"]}}}}"#);
    let mapping = to_graph_type_body(&doc).expect("converts");
    assert_eq!(
        mapping.body.constraints,
        vec![
            // The document's explicit entries first, in document order.
            expected_constraint(
                Some("n_ba"),
                "N",
                false,
                &["a", "zeta"],
                GraphTypeConstraintVerb::Key,
                true,
            ),
            expected_constraint(
                None,
                "N",
                false,
                &["a"],
                GraphTypeConstraintVerb::Unique,
                true,
            ),
            // Then the decode-derived flag entries, in property order,
            // under the library's generated names.
            expected_constraint(
                Some("zeta_N_uniq"),
                "N",
                false,
                &["zeta"],
                GraphTypeConstraintVerb::Unique,
                true,
            ),
            expected_constraint(
                Some("id_N_key"),
                "N",
                false,
                &["id"],
                GraphTypeConstraintVerb::Key,
                true,
            ),
        ]
    );
}

/// A relationship's own constraints target the edge type by label.
#[test]
fn relationship_constraint_definitions_target_the_edge_type() {
    let doc = doc(
        r#","nodes":{"A":{"label":"A","properties":{"p":{"type":"STRING"}}},
             "B":{"label":"B","properties":{"p":{"type":"STRING"}}}},
             "relationships":{"R":{"type":"REL",
             "from":{"node":"A"},"to":{"node":"B"},
             "properties":{"since":{"type":"DATE","must_exist":true}},
             "constraints":{"r_since":{"type":"UNIQUE","properties":["since"],
                                        "name":"r_since"},
                            "r_flag":{"type":"KEY","properties":["since"]}}}}"#,
    );
    let mapping = to_graph_type_body(&doc).expect("converts");
    assert_eq!(
        mapping.body.edge_types[0].properties,
        [not_null_property("since", PredefinedKind::Date)]
    );
    assert_eq!(
        mapping.body.constraints,
        vec![
            expected_constraint(
                Some("r_since"),
                "REL",
                true,
                &["since"],
                GraphTypeConstraintVerb::Unique,
                true,
            ),
            expected_constraint(
                None,
                "REL",
                true,
                &["since"],
                GraphTypeConstraintVerb::Key,
                true
            ),
        ]
    );
}

/// A `KEY`/`UNIQUE` entry over a property whose resolved name is empty
/// — a blank property **id** (since 2.0.0 removed the display `name`
/// member, the resolved name is the id, ADR-0874 §2) on an optional
/// unrepresentable property, the one silent path the declaration
/// guards miss (such a property
/// declares nothing, so its empty name never fails there; the core
/// validation set Relate runs does not include the library's
/// blank-name rule) — is refused, restoring the old converter's
/// shorthand-flag refusal (ADR-0744 §4): the entry spellings arrive
/// expanded into one map, so the decode-derived flag entry and the
/// document's explicit object meet the same guard, never a definition
/// over the empty name.
#[test]
fn key_and_unique_entries_over_an_empty_property_id_fail() {
    // The `key` flag, decode-expanded into a KEY entry listing `""`.
    let flagged = node_doc(json!({"": {"type": "ANY", "key": true}}), json!({}));
    let err = to_graph_type_body(&flagged).expect_err("an empty asserted name fails");
    let text = err.to_string();
    assert!(matches!(&err, OntologyError::Mapping(_)), "{text}");
    assert!(text.contains("Ontology node 'N'"), "{text}");
    assert!(
        text.contains("constraint 'key_N_' lists the empty property name"),
        "{text}"
    );
    assert!(text.contains("non-empty"), "{text}");

    // The explicit `UNIQUE` entry, naming the same blank-id
    // property — one uniform guard, one refusal.
    let listed = node_doc(
        json!({"": {"type": "ANY"}}),
        json!({"c": {"type": "UNIQUE", "properties": [""]}}),
    );
    let err = to_graph_type_body(&listed).expect_err("an empty listed name fails");
    assert!(
        err.to_string()
            .contains("constraint 'c' lists the empty property name"),
        "{err}"
    );
}

/// A `PROPERTY_TYPE` constraint object fails loudly: the body cannot
/// express a property-type assertion (ADR-0364 §5.4).
#[test]
fn property_type_constraints_fail_loudly() {
    let doc = node_doc(
        json!({"p": {"type": "STRING"}}),
        json!({"c": {"type": "PROPERTY_TYPE", "properties": ["p"]}}),
    );
    let err = to_graph_type_body(&doc).expect_err("a PROPERTY_TYPE object fails");
    let text = err.to_string();
    assert!(text.contains("constraint 'c'"), "{text}");
    assert!(text.contains("PROPERTY_TYPE"), "{text}");
}

/// An empty constraint property list and a dangling constraint property
/// reference are refused by the library's core validation at the parse
/// (the old apply-time `Mapping` refusals for these shapes are the
/// validation's now, ADR-0744 §4); the converter's own arms stay loud
/// for a model that reaches it without the core screen, pinned by
/// [`the_converter_arms_stay_loud_behind_the_core_screen`].
#[test]
fn constraint_lists_must_be_non_empty_and_resolvable() {
    // An empty list on a `KEY` entry passes the core validation (the
    // core's empty-list rule covers existence constraints only) and
    // fails at the converter, naming the entry.
    let empty = node_doc(
        json!({"a": {"type": "STRING"}}),
        json!({"c": {"type": "KEY", "properties": []}}),
    );
    let err = to_graph_type_body(&empty).expect_err("an empty list fails");
    let text = err.to_string();
    assert!(text.contains("constraint 'c'"), "{text}");
    assert!(text.contains("no properties"), "{text}");

    // An empty list on an `EXISTS` entry and a dangling property
    // reference are the core validation's refusals, at the parse, with
    // the library's own rows.
    for (what, constraints, needle) in [
        (
            "an empty existence list",
            json!({"c": {"type": "EXISTS", "properties": []}}),
            "Node existence constraint 'c' must have exactly one property.",
        ),
        (
            "a dangling constraint property",
            json!({"c": {"type": "UNIQUE", "properties": ["ghost"]}}),
            "Missing property with id 'ghost' for node constraint 'c'",
        ),
    ] {
        let document = json!({
            "schema": crate::spec::PINNED_SCHEMA_URI,
            "version": "1",
            "id": "test",
            "nodes": {"N": {"label": "N", "properties": {"a": {"type": "STRING"}},
                            "constraints": constraints}},
        })
        .to_string();
        let err = crate::parse_ontology_document(document.as_bytes())
            .err()
            .map(|err| err.to_string())
            .unwrap_or_else(|| panic!("{what}: refused at the parse"));
        assert!(err.contains(needle), "{what}: {err}");
    }
}
