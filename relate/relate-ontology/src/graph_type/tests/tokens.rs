//! The per-token property classification's tests (ADR-0667, on the
//! published model since ADR-0744 §4): every token of the closed
//! 39-token `Neo4jType` enum maps to a declaration or is reported
//! skipped, the untyped and dimensionless forms keep a requirement as
//! `ANY NOT NULL`, vectors resolve their coordinate kinds and
//! dimensions, and the empty resolved name never declares. Split from
//! the converter's test module so the classification's tests sit
//! beside their subject.

use super::*;
use ontology_graph_spec::model::property::Neo4jType;

/// A document with one node `N` whose only property is `p : <token>`.
fn token_doc(token: &str) -> ontology_graph_spec::model::GraphModel {
    node_doc(json!({"p": {"type": token}}), json!({}))
}

/// The one typed property declaration the token tests expect — property
/// `p` with no inline constraint — so each mapping arm states only its
/// `TypeExpr`.
fn expected_props(value_type: TypeExpr) -> Vec<GraphTypePropertyType> {
    vec![GraphTypePropertyType {
        name: SmallName::from_name("p"),
        value_type,
        default_value: None,
        inline_constraint: None,
    }]
}

/// The mapping the test expects for one token, written out independently
/// of the implementation: a declaration of the stated shape, or the
/// skipped unrepresentable form — the variant carrying the skip report's
/// own words, so the expectation table is the one classification the
/// assertion arm reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expected {
    Predefined(PredefinedKind),
    List(PredefinedKind),
    /// No graph-type property type expresses the token: the property
    /// contributes a skip entry and no declaration. The payload is the
    /// report's `<what>` words. The vector tokens are this class here —
    /// this test declares no dimension, so every vector form answers
    /// its dimensionless shape; the coordinate kinds with dimensions
    /// stay pinned by `vector_tokens_map_coordinate_kinds_and_dimensions`.
    Skipped(&'static str),
}

impl Expected {
    /// The declaration a representable token expects, constructed once
    /// per variant so the assertion loop reads one answer.
    fn type_expr(self) -> TypeExpr {
        match self {
            Self::Predefined(kind) => TypeExpr::Predefined {
                kind,
                not_null: false,
            },
            Self::List(kind) => TypeExpr::List {
                element: Box::new(TypeExpr::Predefined {
                    kind,
                    not_null: true,
                }),
                not_null: false,
            },
            Self::Skipped(_) => panic!("a skipped token declares nothing"),
        }
    }
}

fn expected_mapping(ty: Neo4jType) -> Expected {
    use Neo4jType as T;
    match ty {
        T::Any => Expected::Skipped("untyped property"),
        T::ListAny => Expected::Skipped("untyped list property"),
        T::Boolean => Expected::Predefined(PredefinedKind::Boolean),
        T::ListBoolean => Expected::List(PredefinedKind::Boolean),
        T::Date => Expected::Predefined(PredefinedKind::Date),
        T::ListDate => Expected::List(PredefinedKind::Date),
        T::Duration => Expected::Predefined(PredefinedKind::Duration),
        T::ListDuration => Expected::List(PredefinedKind::Duration),
        // The narrow numerics widen for scalars and lists (ADR-0667).
        T::Float32 => Expected::Predefined(PredefinedKind::Float),
        T::ListFloat32 => Expected::List(PredefinedKind::Float),
        T::Float => Expected::Predefined(PredefinedKind::Float),
        T::ListFloat => Expected::List(PredefinedKind::Float),
        T::Integer8 | T::Integer16 | T::Integer32 => Expected::Predefined(PredefinedKind::Integer),
        T::ListInteger8 | T::ListInteger16 | T::ListInteger32 => {
            Expected::List(PredefinedKind::Integer)
        }
        T::Integer => Expected::Predefined(PredefinedKind::Integer),
        T::ListInteger => Expected::List(PredefinedKind::Integer),
        T::LocalDatetime => Expected::Predefined(PredefinedKind::LocalDateTime),
        T::ListLocalDatetime => Expected::List(PredefinedKind::LocalDateTime),
        T::LocalTime => Expected::Predefined(PredefinedKind::LocalTime),
        T::ListLocalTime => Expected::List(PredefinedKind::LocalTime),
        T::Point => Expected::Predefined(PredefinedKind::Point),
        T::ListPoint => Expected::List(PredefinedKind::Point),
        T::String => Expected::Predefined(PredefinedKind::String),
        T::ListString => Expected::List(PredefinedKind::String),
        T::VectorFloat
        | T::VectorFloat32
        | T::VectorInteger
        | T::VectorInteger32
        | T::VectorInteger16
        | T::VectorInteger8 => Expected::Skipped("dimensionless vector property"),
        T::ZonedDatetime => Expected::Predefined(PredefinedKind::ZonedDateTime),
        T::ListZonedDatetime => Expected::List(PredefinedKind::ZonedDateTime),
        T::ZonedTime => Expected::Predefined(PredefinedKind::ZonedTime),
        T::ListZonedTime => Expected::List(PredefinedKind::ZonedTime),
        T::Uuid => Expected::Predefined(PredefinedKind::Uuid),
        // The published enum is `#[non_exhaustive]`: a token a later
        // release adds has no expected mapping yet — this test fails
        // first, so the token is classified deliberately.
        _ => panic!("no expected mapping for a token the fixture list does not know"),
    }
}

/// The skip entries a token test expects for `p` on node `N`: the
/// property's report and the element's drop verdict (every token that
/// reaches this helper empties the element), in the answer's own
/// order — by message, the production ordering. In the same rendered
/// shape [`rendered`](super::rendered) answers.
fn expected_skips(what: &str) -> Vec<(String, Option<String>, String, String)> {
    let mut skips = vec![
        row(
            "N",
            Some("p"),
            "NOT_REPRESENTABLE_TYPE",
            &format!("{what} N.p (not representable)"),
        ),
        row(
            "N",
            None,
            "EMPTY_ELEMENT",
            "element type N has no representable content",
        ),
    ];
    skips.sort_by(|a, b| a.3.cmp(&b.3));
    skips
}

/// Every token of the closed 39-token `Neo4jType` enum, each mapped and
/// reported independently of `token_mapping`'s implementation.
#[test]
fn every_neo4j_token_maps_or_is_reported_skipped() {
    let tokens: Vec<Neo4jType> = crate::fixtures::schema_tokens("Neo4jType");
    assert_eq!(
        tokens.len(),
        39,
        "main's closed Neo4jType enum has 39 tokens"
    );
    for ty in tokens {
        let mapping = to_graph_type_body(&token_doc(ty.as_str()))
            .unwrap_or_else(|e| panic!("{} maps: {e}", ty.as_str()));
        let expected = expected_mapping(ty);
        match expected {
            Expected::Predefined(_) | Expected::List(_) => {
                assert_eq!(
                    mapping.body.node_types[0].properties,
                    expected_props(expected.type_expr()),
                    "{}",
                    ty.as_str()
                );
                assert!(mapping.skipped.is_empty(), "{}", ty.as_str());
            }
            Expected::Skipped(what) => {
                assert!(
                    mapping.body.node_types.is_empty(),
                    "{}: the element is dropped with no representable content",
                    ty.as_str()
                );
                assert_eq!(
                    rendered(&mapping.skipped),
                    expected_skips(what),
                    "{}",
                    ty.as_str()
                );
            }
        }
    }
}

/// A token with no `type` member at all is the untyped form too — the
/// published model defaults it to `ANY` — so it classifies exactly like
/// an explicit `ANY`: a skip entry, no declaration, and — required —
/// `ANY NOT NULL`.
#[test]
fn untyped_and_required_properties() {
    let doc = node_doc(
        json!({
            "misc": {},
            "any": {"type": "ANY"},
            "required_any": {"type": "ANY", "must_exist": true},
            "required_misc": {"must_exist": true},
            "required_list_any": {"type": "LIST<ANY>", "must_exist": true},
        }),
        json!({}),
    );
    let mapping = to_graph_type_body(&doc).expect("converts");
    assert_eq!(
        mapping.body.node_types[0].properties,
        [
            not_null_property("required_any", PredefinedKind::Any),
            not_null_property("required_misc", PredefinedKind::Any),
            not_null_property("required_list_any", PredefinedKind::Any),
        ]
    );
    assert_eq!(
        rendered(&mapping.skipped),
        [
            row(
                "N",
                Some("required_list_any"),
                "NOT_REPRESENTABLE_TYPE",
                "untyped list property N.required_list_any (not representable)"
            ),
            row(
                "N",
                Some("any"),
                "NOT_REPRESENTABLE_TYPE",
                "untyped property N.any (not representable)"
            ),
            row(
                "N",
                Some("misc"),
                "NOT_REPRESENTABLE_TYPE",
                "untyped property N.misc (not representable)"
            ),
            row(
                "N",
                Some("required_any"),
                "NOT_REPRESENTABLE_TYPE",
                "untyped property N.required_any (not representable)"
            ),
            row(
                "N",
                Some("required_misc"),
                "NOT_REPRESENTABLE_TYPE",
                "untyped property N.required_misc (not representable)"
            ),
        ]
    );
}

/// A required dimensionless vector keeps its requirement as `ANY NOT
/// NULL`; an optional one declares nothing.
#[test]
fn dimensionless_vectors() {
    let doc = node_doc(
        json!({
            "optional": {"type": "VECTOR<FLOAT32>"},
            "required": {"type": "VECTOR<INTEGER8>", "must_exist": true},
        }),
        json!({}),
    );
    let mapping = to_graph_type_body(&doc).expect("converts");
    assert_eq!(
        mapping.body.node_types[0].properties,
        [not_null_property("required", PredefinedKind::Any)]
    );
    assert_eq!(
        rendered(&mapping.skipped),
        [
            row(
                "N",
                Some("optional"),
                "NOT_REPRESENTABLE_TYPE",
                "dimensionless vector property N.optional (not representable)"
            ),
            row(
                "N",
                Some("required"),
                "NOT_REPRESENTABLE_TYPE",
                "dimensionless vector property N.required (not representable)"
            ),
        ]
    );
}

/// A graph-type vector needs a positive dimension (ADR-0364 §5.4).
#[test]
fn a_non_positive_vector_dimension_fails_loudly() {
    for dimension in [0, -1] {
        let doc = node_doc(
            json!({"p": {"type": "VECTOR<FLOAT>", "dimension": dimension}}),
            json!({}),
        );
        let err = to_graph_type_body(&doc).expect_err("a non-positive dimension fails");
        let text = err.to_string();
        assert!(matches!(&err, OntologyError::Mapping(_)), "{text}");
        assert!(text.contains("property 'p'"), "{text}");
        assert!(text.contains(&format!("dimension {dimension}")), "{text}");
        assert!(text.contains("positive"), "{text}");
    }
}

/// The exact inner coordinate kinds inside vectors, with dimensions.
#[test]
fn vector_tokens_map_coordinate_kinds_and_dimensions() {
    let doc = node_doc(
        json!({
            "vf":   {"type": "VECTOR<FLOAT>", "dimension": 3},
            "vf32": {"type": "VECTOR<FLOAT32>", "dimension": 4},
            "vi":   {"type": "VECTOR<INTEGER>", "dimension": 5},
            "vi32": {"type": "VECTOR<INTEGER32>", "dimension": 6},
            "vi16": {"type": "VECTOR<INTEGER16>", "dimension": 7},
            "vi8":  {"type": "VECTOR<INTEGER8>", "dimension": 8},
        }),
        json!({}),
    );
    let mapping = to_graph_type_body(&doc).expect("vectors convert");
    let vectors: Vec<(Option<VectorCoordKind>, Option<i64>)> = mapping.body.node_types[0]
        .properties
        .iter()
        .map(|p| match p.value_type {
            TypeExpr::Vector {
                coord, dimension, ..
            } => (coord, dimension),
            ref other => panic!("expected a vector type, got {other:?}"),
        })
        .collect();
    assert_eq!(
        vectors,
        [
            (Some(VectorCoordKind::Float64), Some(3)),
            (Some(VectorCoordKind::Float32), Some(4)),
            (Some(VectorCoordKind::Int64), Some(5)),
            (Some(VectorCoordKind::Int32), Some(6)),
            (Some(VectorCoordKind::Int16), Some(7)),
            (Some(VectorCoordKind::Int8), Some(8)),
        ]
    );
}

/// Empty names never declare or assert; a descriptive empty-named
/// property is carried and reported skipped. A flagged or listed empty
/// name is a requirement the declaration cannot express — the
/// requirement is what fails.
#[test]
fn empty_named_properties_fail_when_declared_or_asserted() {
    let declared = node_doc(json!({"": {"type": "STRING"}}), json!({}));
    let err = to_graph_type_body(&declared).expect_err("an empty declared name fails");
    let text = err.to_string();
    assert!(matches!(&err, OntologyError::Mapping(_)), "{text}");
    assert!(text.contains("Ontology node 'N'"), "{text}");
    assert!(text.contains("property ''"), "{text}");
    assert!(text.contains("non-empty"), "{text}");

    // The `must_exist` shorthand arrives as an EXISTS entry; the
    // requirement it places on the empty-named property is what fails.
    let flagged = node_doc(json!({"": {"must_exist": true}}), json!({}));
    let err = to_graph_type_body(&flagged).expect_err("an empty asserted name fails");
    let text = err.to_string();
    assert!(text.contains("property ''"), "{text}");
    assert!(text.contains("non-empty"), "{text}");

    let listed = node_doc(
        json!({"": {}}),
        json!({"c": {"type": "EXISTS", "properties": [""]}}),
    );
    let err = to_graph_type_body(&listed).expect_err("an empty listed name fails");
    let text = err.to_string();
    // The requirement the object places on the empty-named property is
    // what fails: an empty name cannot declare.
    assert!(text.contains("property ''"), "{text}");
    assert!(text.contains("non-empty"), "{text}");

    // A KEY or UNIQUE entry listing the empty property name names the
    // entry in its refusal.
    let asserted = node_doc(
        json!({"": {}}),
        json!({"c": {"type": "KEY", "properties": [""]}}),
    );
    let err = to_graph_type_body(&asserted).expect_err("an empty listed key name fails");
    let text = err.to_string();
    assert!(text.contains("constraint 'c'"), "{text}");
    assert!(text.contains("non-empty"), "{text}");

    // A purely descriptive empty-named property reports its untyped
    // skip and declares nothing.
    let descriptive = node_doc(json!({"": {}}), json!({}));
    let mapping = to_graph_type_body(&descriptive).expect("a descriptive property converts");
    assert!(mapping.body.node_types.is_empty());
    assert!(rendered(&mapping.skipped).contains(&row(
        "N",
        Some(""),
        "NOT_REPRESENTABLE_TYPE",
        "untyped property N. (not \
         representable)"
    )));
}
