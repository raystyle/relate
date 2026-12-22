//! The movies fixture's mapping pins (ADR-0667): four contracts over
//! one compiled fixture — the node declarations, the edge
//! declarations, the constraint-order table, the skip reports — each
//! its own test, so a failure names its contract.

use super::*;
use relate_parser::{PredefinedKind, TypeExpr};

/// The movies fixture (ADR-0667): `schema/movies.json`, whose derived
/// constraint count and skip reports this module pins.
const MOVIES_JSON: &str = include_str!("../../../schema/movies.json");

/// The movies fixture's mapping, compiled through this one helper —
/// every contract this module pins reads it, never its own parse and
/// convert pair.
fn movies_mapping() -> GraphTypeMapping {
    let doc = crate::parse_ontology_document(MOVIES_JSON.as_bytes()).expect("movies validates");
    to_graph_type_body(&doc).expect("movies converts")
}

/// Node types, in document order: no aliases, the identifying labels,
/// the implied labels, the declared property names (the resolved
/// names) — and the required
/// declarations are NOT NULL.
#[test]
fn node_types_declare_labels_and_properties() {
    let mapping = movies_mapping();
    assert_eq!(mapping.body.node_types.len(), 3);
    let actor = &mapping.body.node_types[0];
    assert_eq!(actor.alias, None);
    assert_eq!(actor.identifying_label, "Actor");
    assert!(actor.implied_labels.is_empty());
    assert_eq!(property_names(actor), ["id", "name", "email"]);
    let movie = &mapping.body.node_types[1];
    assert_eq!(movie.alias, None);
    assert_eq!(movie.identifying_label, "Movie");
    assert_eq!(movie.implied_labels, ["Entity"]);
    assert_eq!(property_names(movie), ["id", "genre"]);
    let director = &mapping.body.node_types[2];
    assert_eq!(director.alias, None);
    assert_eq!(director.identifying_label, "Director");
    assert!(director.implied_labels.is_empty());
    assert_eq!(property_names(director), ["id"]);
    // The required declarations are NOT NULL.
    assert_eq!(actor.properties[0].value_type, string_type(false));
    assert_eq!(actor.properties[1].value_type, string_type(true));
    assert_eq!(actor.properties[2].value_type, string_type(false));
}

/// Edge types: both endpoints as label references.
#[test]
fn edge_types_declare_label_referenced_endpoints() {
    let mapping = movies_mapping();
    assert_eq!(mapping.body.edge_types.len(), 2);
    let acted_in = &mapping.body.edge_types[0];
    assert_eq!(acted_in.identifying_label, "ACTED_IN");
    assert_eq!(acted_in.source, label_ref("Actor", true));
    assert_eq!(acted_in.target, label_ref("Movie", true));
    assert_eq!(acted_in.properties[0].name, "roles");
    assert_eq!(
        acted_in.properties[0].value_type,
        TypeExpr::List {
            element: Box::new(TypeExpr::Predefined {
                kind: PredefinedKind::String,
                not_null: true,
            }),
            not_null: true,
        }
    );
    let directed = &mapping.body.edge_types[1];
    assert_eq!(directed.identifying_label, "DIRECTED");
    assert_eq!(directed.source, label_ref("Director", true));
    assert_eq!(directed.target, label_ref("Movie", true));
    assert_eq!(directed.properties[0].name, "score");
    assert_eq!(
        directed.properties[0].value_type,
        TypeExpr::Predefined {
            kind: PredefinedKind::Float,
            not_null: false,
        }
    );
}

/// The six named constraint definitions (ADR-0744 §4's uniform entry
/// compilation): relationships are converted before nodes, and within
/// an element the document's explicit entries come first in document
/// order — keeping their own names — then the decode-derived flag
/// entries in property order under the library's generated names
/// (Movie's explicit `unique_movie_genre` precedes its derived
/// `id_Movie_key`; Actor's are all derived, in property order). The
/// kind is compared as the typed verb it already is — no hand-written
/// string round-trip over the typed value.
#[test]
fn constraint_definitions_keep_document_order_and_names() {
    let mapping = movies_mapping();
    let named: Vec<(Option<String>, bool, Vec<String>, GraphTypeConstraintVerb)> = mapping
        .body
        .constraints
        .iter()
        .map(|c| {
            (
                c.name.as_ref().map(|name| name.to_string()),
                c.is_edge,
                c.properties
                    .iter()
                    .map(|property| property.to_string())
                    .collect(),
                c.kind.clone(),
            )
        })
        .collect();
    assert_eq!(
        named,
        [
            (
                Some("actedin_roles_key".to_owned()),
                true,
                vec!["roles".to_owned()],
                GraphTypeConstraintVerb::Key
            ),
            (
                Some("id_Actor_key".to_owned()),
                false,
                vec!["id".to_owned()],
                GraphTypeConstraintVerb::Key
            ),
            (
                Some("email_Actor_uniq".to_owned()),
                false,
                vec!["email".to_owned()],
                GraphTypeConstraintVerb::Unique
            ),
            (
                Some("unique_movie_genre".to_owned()),
                false,
                vec!["genre".to_owned()],
                GraphTypeConstraintVerb::Unique
            ),
            (
                Some("id_Movie_key".to_owned()),
                false,
                vec!["id".to_owned()],
                GraphTypeConstraintVerb::Key
            ),
            (
                Some("id_Director_key".to_owned()),
                false,
                vec!["id".to_owned()],
                GraphTypeConstraintVerb::Key
            ),
        ]
    );
}

/// The seven skip reports, exactly — the four structured cells each
/// (ADR-0826).
#[test]
fn skip_reports_are_the_seven_exactly() {
    let mapping = movies_mapping();
    assert_eq!(
        rendered(&mapping.skipped),
        [
            row("DIRECTED", None, "NO_EQUIVALENT", "aliases on DIRECTED"),
            row(
                "ACTED_IN",
                None,
                "NO_EQUIVALENT",
                "cardinality on ACTED_IN.to"
            ),
            row("DIRECTED", None, "NO_EQUIVALENT", "description on DIRECTED"),
            row(
                "DIRECTED",
                Some("score"),
                "NO_EQUIVALENT",
                "description on DIRECTED.score"
            ),
            row(
                "Movie",
                Some("genre"),
                "NO_EQUIVALENT",
                "one_of on Movie.genre"
            ),
            row("Movie", None, "NO_EQUIVALENT", "optional labels on Movie"),
            row("DIRECTED", None, "NO_EQUIVALENT", "reference on DIRECTED"),
        ]
    );
}

/// The `STRING [NOT NULL]` declaration shape the movies tests expect.
fn string_type(not_null: bool) -> TypeExpr {
    TypeExpr::Predefined {
        kind: PredefinedKind::String,
        not_null,
    }
}

/// One element spec's declared property names, in declaration order.
fn property_names(element: &GraphTypeNodeTypeSpec) -> Vec<String> {
    element
        .properties
        .iter()
        .map(|property| property.name.to_string())
        .collect()
}
