//! The endpoint-resolution concern's tests (ADR-0667, on the published
//! model since ADR-0744 §4): relationship endpoints resolve by label (a
//! node reference to the node's identifying label, a label-only target
//! a plain label reference), the three endpoint failures name the
//! relationship and the end, and the entry failures — a node without an
//! identifying label, a type declared by several entries — fail or
//! report in the mapper's exact words. A type-less relationship entry
//! no longer reaches the converter (the published schema and the
//! library's decode both require the member); the empty-string
//! spelling is the one form that does, and it fails here. The
//! declaration policy's own tests (restatements, the multi-pair
//! verdict) live in `relationships.rs`.

use super::*;

/// Endpoints resolve by label: a node reference to a declared node type
/// resolves to its identifying label with `implies: true` (an explicit
/// label must spell it exactly), and a label-only endpoint is a plain
/// label reference with no declared-type implication.
#[test]
fn endpoints_resolve_by_label() {
    let doc = doc(
        r#","nodes":{"a":{"label":"A","properties":{"p":{"type":"STRING"}}},
             "b":{"labels":{"identifier":"B"},"properties":{"p":{"type":"STRING"}}}},
             "relationships":{
             "node-only":{"type":"R1","from":{"node":"a"},"to":{"node":"b"}},
             "labeled":{"type":"R2","from":{"node":"a","label":"A"},
                                  "to":{"node":"b","label":"B"}},
             "label-only":{"type":"R3","from":{"label":"Trailer"},"to":{"node":"a"}},
             "label-only-declared":{"type":"R4","from":{"label":"A"},"to":{"node":"b"}}}"#,
    );
    let mapping = to_graph_type_body(&doc).expect("converts");
    let endpoints: Vec<(GraphTypeElementRef, GraphTypeElementRef)> = mapping
        .body
        .edge_types
        .iter()
        .map(|edge| (edge.source.clone(), edge.target.clone()))
        .collect();
    assert_eq!(
        endpoints,
        [
            (label_ref("A", true), label_ref("B", true)),
            (label_ref("A", true), label_ref("B", true)),
            (label_ref("Trailer", false), label_ref("A", true)),
            (label_ref("A", false), label_ref("B", true)),
        ]
    );
}

/// A node entry with no representable content is dropped from
/// `node_types` — its constraints target the label without `implies`,
/// and relationship endpoints referencing it must do the same so the
/// body never carries `(:Label =>)` for an undeclared node type. Nodes
/// that survive via implied labels or `ANY NOT NULL` keep `implies`.
#[test]
fn endpoints_to_dropped_nodes_stay_plain_label_refs() {
    let doc = doc(r#","nodes":{
             "item":{"label":"Item","properties":{"name":{"type":"STRING"}}},
             "tag":{"label":"Tag"},
             "other_empty":{"label":"OtherEmpty"},
             "unrep_opt":{"label":"UnrepOpt","properties":{"misc":{"type":"ANY"}}},
             "implied_only":{"labels":{"identifier":"ImpliedOnly","implied":["Thing"]}},
             "unrep_req":{"label":"UnrepReq","properties":{"id":{"type":"ANY","must_exist":true}}}},
             "relationships":{
             "tagged":{"type":"TAGGED","from":{"node":"item"},"to":{"node":"tag"}},
             "both_empty":{"type":"LINKED","from":{"node":"tag","label":"Tag"},"to":{"node":"other_empty"}},
             "to_unrep_opt":{"type":"HAS_MISC","from":{"node":"item"},"to":{"node":"unrep_opt"}},
             "to_implied":{"type":"IS_IMPLIED","from":{"node":"item"},"to":{"node":"implied_only"}},
             "to_unrep_req":{"type":"HAS_REQ","from":{"node":"item"},"to":{"node":"unrep_req"}}}"#);
    let mapping = to_graph_type_body(&doc).expect("converts");
    let endpoints: Vec<(SmallName, GraphTypeElementRef, GraphTypeElementRef)> = mapping
        .body
        .edge_types
        .iter()
        .map(|edge| {
            (
                edge.identifying_label.clone(),
                edge.source.clone(),
                edge.target.clone(),
            )
        })
        .collect();
    assert_eq!(
        endpoints,
        [
            (
                SmallName::from_name("TAGGED"),
                label_ref("Item", true),
                label_ref("Tag", false),
            ),
            (
                SmallName::from_name("LINKED"),
                label_ref("Tag", false),
                label_ref("OtherEmpty", false),
            ),
            (
                SmallName::from_name("HAS_MISC"),
                label_ref("Item", true),
                label_ref("UnrepOpt", false),
            ),
            (
                SmallName::from_name("IS_IMPLIED"),
                label_ref("Item", true),
                label_ref("ImpliedOnly", true),
            ),
            (
                SmallName::from_name("HAS_REQ"),
                label_ref("Item", true),
                label_ref("UnrepReq", true),
            ),
        ]
    );
    let reports = rendered(&mapping.skipped);
    assert!(
        reports.contains(&row(
            "tag",
            None,
            "EMPTY_ELEMENT",
            "element type tag has no representable content"
        )),
        "{reports:?}"
    );
    assert!(
        reports.contains(&row(
            "unrep_opt",
            None,
            "EMPTY_ELEMENT",
            "element type unrep_opt has no representable content"
        )),
        "{reports:?}"
    );
}

/// The endpoint failures, in the mapper's exact words. An endpoint
/// naming no node entry is refused earlier — the library's core
/// validation flags it at the parse (ADR-0744 §4 adopts the core set) —
/// so the converter's remaining endpoint failures are the mislabeled
/// reference and the bare endpoint.
#[test]
fn endpoint_failures_name_the_relationship_and_end() {
    let cases: &[(&str, &str)] = &[
        // An endpoint label that is not the referenced node's
        // identifying label.
        (
            r#""mislabeled":{"type":"R","from":{"node":"A","label":"Wrong"},
                             "to":{"node":"A"}}"#,
            "Ontology relationship 'mislabeled' references 'from' node 'A' with label \
             'Wrong', which the node does not have.",
        ),
        // An endpoint with neither a node nor a label (empty, or
        // whitespace-only spellings of either).
        (
            r#""bare":{"type":"R","from":{},"to":{"node":"A"}}"#,
            "Ontology relationship 'bare' has a 'from' target naming neither a node nor \
             a label; a target names a node or a label",
        ),
    ];
    for (entry, message) in cases {
        let doc = doc(&format!(
            r#","nodes":{{"A":{{"label":"A"}}}},"relationships":{{{entry}}}"#
        ));
        let err = to_graph_type_body(&doc).expect_err("the endpoint fails");
        let text = err.to_string();
        assert!(matches!(err, OntologyError::Mapping(_)), "{text}");
        assert!(text.contains(message), "{text}");
    }
    let whitespace = doc(r#","nodes":{"A":{"label":"A"}},
             "relationships":{"R":{"type":"R","from":{"node":" "},"to":{"node":"A"}}}"#);
    let err = to_graph_type_body(&whitespace).expect_err("a whitespace node is absent");
    assert!(
        err.to_string().contains(
            "Ontology relationship 'R' has a 'from' target naming neither a node \
                       nor a label; a target names a node or a label"
        ),
        "{err}"
    );

    // The unknown node entry: the core validation's own refusal, at the
    // parse, naming the relationship and the node id.
    let err = crate::parse_ontology_document(
        r#"{"schema":"https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json","version":"1","id":"t","nodes":{"A":{"label":"A"}},"relationships":{"unknown":{"type":"R","from":{"node":"Missing"},"to":{"node":"A"}}}}"#.as_bytes(),
    )
    .expect_err("an unknown endpoint node is refused at the parse");
    let text = err.to_string();
    assert!(
        text.contains("Missing node with id 'Missing' for relationship 'unknown'"),
        "{text}"
    );
    assert!(text.contains("/relationships/unknown/from/node"), "{text}");
}

/// A relationship entry without a `type` member is refused before the
/// converter — the published schema requires it (ADR-0744 §4 supersedes
/// ADR-0667's apply-time relaxation) — while the empty-string spelling
/// reaches the converter and fails there naming the entry. A node
/// without an identifying label and a type declared by several
/// relationship entries keep their converter verdicts.
#[test]
fn the_entry_failures_and_the_duplicated_type() {
    // The missing member: the schema's required check refuses the
    // parse, naming the entry and the member.
    let err = crate::parse_ontology_document(
        r#"{"schema":"https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json","version":"1","id":"t","nodes":{"A":{"label":"A"}},"relationships":{"R":{"from":{"node":"A"},"to":{"node":"A"}}}}"#.as_bytes(),
    )
    .expect_err("a type-less relationship entry is refused at the parse");
    let text = err.to_string();
    assert!(
        text.contains("\"type\" is a required property") && text.contains("/relationships/R"),
        "{text}"
    );

    // The empty-string spelling decodes and fails at the converter.
    let typeless = doc(r#","nodes":{"A":{"label":"A"}},
        "relationships":{"R":{"type":"","from":{"node":"A"},"to":{"node":"A"}}}"#);
    let err = to_graph_type_body(&typeless).expect_err("an empty-string type fails");
    assert!(
        err.to_string()
            .contains("Ontology relationship 'R' has no type."),
        "{err}"
    );

    let unlabeled = doc(r#","nodes":{"N":{"label":null,"properties":{"p":{"type":"STRING"}}}}"#);
    let err = to_graph_type_body(&unlabeled).expect_err("a node needs a label to be convertible");
    assert!(
        err.to_string()
            .contains("Ontology node 'N' has no identifying label."),
        "{err}"
    );

    // A type declared by several entries: none of the entries is
    // applied, and the type is reported rather than merged.
    let located_in = doc(
        r#","nodes":{"A":{"label":"A","properties":{"p":{"type":"STRING"}}},
             "B":{"label":"B","properties":{"p":{"type":"STRING"}}}},
             "relationships":{
             "first":{"type":"LOCATED_IN","from":{"node":"A"},"to":{"node":"B"}},
             "second":{"type":"LOCATED_IN","from":{"node":"B"},"to":{"node":"A"}}}"#,
    );
    let mapping = to_graph_type_body(&located_in).expect("converts");
    assert!(mapping
        .body
        .edge_types
        .iter()
        .all(|edge| edge.identifying_label != "LOCATED_IN"));
    assert!(rendered(&mapping.skipped).contains(&row(
        "LOCATED_IN",
        None,
        "AMBIGUOUS_RELATIONSHIP_TYPE",
        "relationship type LOCATED_IN is declared by multiple entries, none of which is applied"
    )));
}
