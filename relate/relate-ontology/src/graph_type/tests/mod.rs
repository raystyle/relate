//! The converter's test module: the concern files carry the suite —
//! `tokens` (the per-token property classification and its declaration
//! policy), `constraints` (the standalone constraint definitions),
//! `endpoints` (the relationship-entry resolution and failures),
//! `relationships` (the ADR-0668 declaration policy), `movies` (the
//! full-mapping fixture) — and this module keeps the shared fixtures
//! plus the conversion-level tests (the skip report overview,
//! determinism).

mod constraints;
mod endpoints;
mod movies;
mod relationships;
mod tokens;

use super::*;
use crate::tests::doc;
use relate_names::SmallName;
use relate_parser::{
    GraphTypeConstraintSpec, GraphTypeConstraintVerb, GraphTypePropertyType, OptionsForm,
    PredefinedKind, TypeExpr, VectorCoordKind,
};
use serde_json::json;

/// A document with one node `N` carrying `properties` and `constraints`.
fn node_doc(
    properties: serde_json::Value,
    constraints: serde_json::Value,
) -> ontology_graph_spec::model::GraphModel {
    let node = json!({
        "label": "N",
        "properties": properties,
        "constraints": constraints,
    });
    doc(&format!(",\"nodes\":{{\"N\":{node}}}"))
}

/// The label reference the revised endpoints and constraint targets
/// produce, in the parser's canonical `(:Label =>)` shape.
fn label_ref(label: &str, implies: bool) -> GraphTypeElementRef {
    GraphTypeElementRef::InSitu {
        alias: None,
        label: SmallName::from_name(label),
        implies,
    }
}

/// The skip reports' rendered cells, in the answer's order: the
/// element, the property id (`None` for element-level reports), the
/// kind token and the message — the apply row's wire shape (ADR-0826),
/// so an expectation spells the contract, never the report's struct.
fn rendered(reports: &[SkipReport]) -> Vec<(String, Option<String>, String, String)> {
    reports
        .iter()
        .map(|report| {
            (
                report.element.clone(),
                report.property().map(|property| property.id.clone()),
                report.kind().as_str().to_string(),
                report.message(),
            )
        })
        .collect()
}

/// One typed property declaration of a required unrepresentable
/// property — the `ANY NOT NULL` existence alias every skip-carrying
/// required property keeps (ADR-0667), named once for the token and
/// vector tests.
fn not_null_property(name: &str, kind: PredefinedKind) -> GraphTypePropertyType {
    GraphTypePropertyType {
        name: SmallName::from_name(name),
        value_type: TypeExpr::Predefined {
            kind,
            not_null: true,
        },
        default_value: None,
        inline_constraint: None,
    }
}

/// One expected report row, borrowed-spelled: the element, the
/// property id (`None` for element-level), the kind token, the
/// message — the test-side spelling of the wire shape [`rendered`]
/// answers, owning what a literal cannot.
fn row(
    element: &str,
    property: Option<&str>,
    kind: &str,
    message: &str,
) -> (String, Option<String>, String, String) {
    (
        element.to_string(),
        property.map(str::to_string),
        kind.to_string(),
        message.to_string(),
    )
}

/// The descriptive constructs the conversion leaves out, each reported
/// in the mapper's `"<what> on <where>"` shape.
#[test]
fn descriptive_constructs_are_reported_as_skips() {
    let doc = doc(r#","nodes":{"Decorated":{"label":"Decorated",
             "description":"A decorated node.","aliases":["Dressed"],
             "reference":"https://example.com/decorated-node",
             "labels":{"identifier":"Decorated","optional":["Fancy"],
                        "implied":["Entity"]},
             "properties":{"decorated":{"type":"STRING",
                             "description":"A decorated property.",
                             "aliases":["decorated alias"],
                             "reference":"https://example.com/decorated",
                             "pattern":"^[a-z]+$"},
                            "choice":{"type":"STRING",
                             "one_of":["a","b"]}}}},
             "relationships":{"R":{"type":"R",
             "from":{"node":"Decorated","count":2},
             "to":{"node":"Decorated","min_count":1}}}"#);
    let mapping = to_graph_type_body(&doc).expect("converts");
    assert_eq!(
        rendered(&mapping.skipped),
        [
            row(
                "Decorated",
                Some("decorated"),
                "NO_EQUIVALENT",
                "alias on Decorated.decorated"
            ),
            row("Decorated", None, "NO_EQUIVALENT", "aliases on Decorated"),
            row("R", None, "NO_EQUIVALENT", "cardinality on R.from"),
            row("R", None, "NO_EQUIVALENT", "cardinality on R.to"),
            row(
                "Decorated",
                None,
                "NO_EQUIVALENT",
                "description on Decorated"
            ),
            row(
                "Decorated",
                Some("decorated"),
                "NO_EQUIVALENT",
                "description on Decorated.decorated"
            ),
            row(
                "Decorated",
                Some("choice"),
                "NO_EQUIVALENT",
                "one_of on Decorated.choice"
            ),
            row(
                "Decorated",
                None,
                "NO_EQUIVALENT",
                "optional labels on Decorated"
            ),
            row(
                "Decorated",
                Some("decorated"),
                "NO_EQUIVALENT",
                "pattern on Decorated.decorated"
            ),
            row("Decorated", None, "NO_EQUIVALENT", "reference on Decorated"),
            row(
                "Decorated",
                Some("decorated"),
                "NO_EQUIVALENT",
                "reference on Decorated.decorated"
            ),
        ]
    );
}

#[test]
fn the_conversion_is_deterministic() {
    let document = doc(
        r#","nodes":{"N":{"label":"N","properties":{"id":{"type":"STRING","key":true}}}},
        "relationships":{"R":{"type":"R","from":{"node":"N"},"to":{"node":"N"}}}"#,
    );
    assert_eq!(
        to_graph_type_body(&document).expect("converts"),
        to_graph_type_body(&document).expect("converts")
    );
}
