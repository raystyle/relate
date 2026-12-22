//! The typed extension envelopes on the published engine (ADR-0744 §4):
//! element and document `extensions` — the index map, `display`, and
//! the free-form `custom` payloads — the `data_source_*` document
//! members, and (the 1.2.0 delta, ADR-0810) every data-source mapping
//! entry's own `custom`. The refusals are the published library's — its
//! embedded JSON Schema for the closed shapes, its `CustomValue` decode
//! for the null-free value domain.

use relate_ontology::{
    canonicalize_ontology_document, parse_ontology_document, CustomValue, Mapping,
};

use crate::support::{json_doc, refused};

// ---------------------------------------------------------------------------
// Extension clauses
// ---------------------------------------------------------------------------

#[test]
fn typed_extensions_are_accepted() {
    let doc = parse_ontology_document(
        json_doc(
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"type\":\"STRING\"}},\"extensions\":{\
             \"indexes\":{\
             \"i-range\":{\"type\":\"RANGE\",\"labels\":[\"N\"],\"properties\":[\"p\"],\
                         \"options\":null,\"custom\":{},\"name\":null},\
             \"i-fulltext\":{\"type\":\"FULLTEXT\",\"labels\":[\"N\"],\"properties\":[\"p\"],\
                            \"options\":{\"type\":\"FULLTEXT\",\
                                        \"fulltext.default_analyzer\":\"standard\",\
                                        \"fulltext.eventually_consistent\":true}}},\
             \"display\":{\"x\":1,\"y\":2.5,\"colour\":\"#fff\",\"custom\":{\"icon\":\"n\"}},\
             \"custom\":{\"owner\":\"relate\"}}}},\
             \"relationships\":{\"R\":{\"type\":\"R\",\"from\":{\"node\":\"N\"},\
                    \"to\":{\"node\":\"N\"},\"properties\":{\"p\":{\"type\":\"STRING\"}},\
                    \"extensions\":{\"indexes\":{\"i\":{\"type\":\"LOOKUP\",\
                    \"properties\":[\"p\"],\"custom\":{}}}}}}",
        )
        .as_bytes(),
    )
    .unwrap();
    // The payloads ride the typed model, in source order.
    let node = &doc.nodes["N"];
    let indexes = &node.extensions.indexes;
    assert_eq!(indexes.len(), 2);
    assert_eq!(
        indexes["i-fulltext"]
            .options
            .as_ref()
            .map(|options| options.index_type().as_str()),
        Some("FULLTEXT")
    );
    assert_eq!(
        node.extensions.display.as_ref().map(|d| d.colour.clone()),
        Some(Some("#fff".to_owned()))
    );
    assert_eq!(
        node.extensions.custom.get("owner"),
        Some(&relate_ontology::CustomValue::String("relate".to_owned()))
    );
    assert_eq!(
        doc.relationships["R"].extensions.indexes["i"]
            .r#type
            .as_str(),
        "LOOKUP"
    );
}

#[test]
fn document_extensions_are_carried_structurally() {
    // Document `data_source_tables` / `data_source_mappings` / `custom`
    // / `tools` are carried structurally (the 2.0.0 mapping shape:
    // identification by `identifying_properties` or
    // `identifying_columns`, endpoints by `IdentifierMapping`,
    // ADR-0874 §3).
    let doc = parse_ontology_document(
        json_doc(
            ",\"extensions\":{\
             \"data_source_tables\":{\"t\":{\"source\":\"csv\",\"columns\":[{\"name\":\"id\",\
             \"type\":\"varchar\",\"suggested\":\"STRING\",\"supported\":[\"STRING\",\"UUID\"],\
             \"nullable\":false}],\
             \"primary_keys\":[\"id\"],\"foreign_keys\":{\"fk\":{\"columns\":[\"id\"],\
             \"references\":{\"table\":\"t\",\"columns\":[\"id\"]}}}}},\
             \"data_source_mappings\":{\"m\":[{\"type\":\"NODE\",\"node\":\"N\",\"table\":\"t\",\
             \"properties\":{\"id\":{\"column\":\"id\"}},\"mode\":\"MERGE\",\
             \"identifying_properties\":[\"id\"],\"depends_on\":\"\",\"id\":\"n\"},\
             {\"type\":\"QUERY\",\"table\":\"t\",\"query\":\"RETURN 1\",\"depends_on\":\"\"},\
             {\"type\":\"RELATIONSHIP\",\"relationship\":\"R\",\"table\":\"t\",\
              \"from_node_identifier\":[{\"relationship_column\":\"fid\",\"node_column\":\"nid\"}],\
              \"to_node_identifier\":[{\"relationship_column\":\"tid\",\"node_column\":\"tid\"}],\"properties\":{},\
              \"mode\":\"CREATE\",\"depends_on\":\"\"}]},\
             \"tools\":{\"similar\":{\"type\":\"CANONICAL_READ_QUERY\",\"name\":\"similar\",\
              \"description\":\"similar nodes\",\"query\":\"MATCH (a) RETURN a\",\
              \"parameters\":{\"label\":{\"type\":\"STRING\"}}}},\
             \"custom\":{\"owner\":\"relate\"}}",
        )
        .as_bytes(),
    )
    .unwrap();
    let extensions = &doc.extensions;
    assert_eq!(extensions.data_source_tables.len(), 1);
    assert_eq!(extensions.data_source_tables["t"].columns.len(), 1);
    assert_eq!(extensions.data_source_mappings["m"].len(), 3);
    assert_eq!(extensions.tools.len(), 1);
    assert!(extensions.custom.contains_key("owner"));
}

#[test]
fn data_source_mapping_entries_carry_custom() {
    // The 1.2.0 delta: every data-source mapping entry — node,
    // relationship and query — carries a `custom` map of the same
    // closed-value payload the document-level `custom` takes, and the
    // canonical form writes it back out. The entries use the 2.0.0
    // identification shape (identifying properties, identifier
    // mappings — ADR-0874 §3).
    let doc = parse_ontology_document(
        json_doc(
            ",\"extensions\":{\
             \"data_source_mappings\":{\"m\":[{\"type\":\"NODE\",\"node\":\"N\",\"table\":\"t\",\
             \"properties\":{},\"mode\":\"MERGE\",\"depends_on\":\"\",\
             \"custom\":{\"owner\":\"relate\",\"nest\":{\"k\":1}}},\
             {\"type\":\"QUERY\",\"table\":\"t\",\"query\":\"RETURN 1\",\"depends_on\":\"\",\
             \"custom\":{\"q\":1}},\
             {\"type\":\"RELATIONSHIP\",\"relationship\":\"R\",\"table\":\"t\",\
              \"from_node_identifier\":[{\"relationship_column\":\"fid\",\"node_column\":\"fid\"}],\
              \"to_node_identifier\":[{\"relationship_column\":\"tid\",\"node_column\":\"tid\"}],\"properties\":{},\
              \"mode\":\"CREATE\",\"depends_on\":\"\",\"custom\":{\"r\":true}}]}}",
        )
        .as_bytes(),
    )
    .unwrap();
    let mappings = &doc.extensions.data_source_mappings["m"];
    assert_eq!(mappings.len(), 3);
    fn custom_of<'a>(mapping: &'a Mapping, key: &str) -> Option<&'a CustomValue> {
        let custom = match mapping {
            Mapping::Node(entry) => &entry.custom,
            Mapping::Relationship(entry) => &entry.custom,
            Mapping::Query(entry) => &entry.custom,
            // The enum is `#[non_exhaustive]` upstream: a variant this
            // test does not name is a loud failure, never a silent skip.
            _ => panic!("a mapping variant the test does not name"),
        };
        custom.get(key)
    }
    assert_eq!(
        custom_of(&mappings[0], "owner"),
        Some(&CustomValue::String("relate".to_owned()))
    );
    assert_eq!(
        custom_of(&mappings[0], "nest"),
        Some(&CustomValue::Map(
            [("k".to_owned(), CustomValue::Integer(1))]
                .into_iter()
                .collect()
        ))
    );
    assert_eq!(custom_of(&mappings[1], "q"), Some(&CustomValue::Integer(1)));
    assert_eq!(
        custom_of(&mappings[2], "r"),
        Some(&CustomValue::Boolean(true))
    );
    // The canonical form carries every entry's payload back out.
    let canonical = canonicalize_ontology_document(
        json_doc(
            ",\"extensions\":{\
             \"data_source_mappings\":{\"m\":[{\"type\":\"QUERY\",\"table\":\"t\",\
             \"query\":\"RETURN 1\",\"depends_on\":\"\",\"custom\":{\"q\":1}}]}}",
        )
        .as_bytes(),
    )
    .unwrap();
    assert!(canonical.contains("\"custom\":{\"q\":1}"), "{canonical}");
}

#[test]
fn extension_envelopes_are_closed_and_typed_payloads_are_checked() {
    // One rejection table: every row is a document fragment and the
    // needles its error must carry. The envelopes are closed (only the
    // schema's members are accepted) and the typed payloads fail the
    // library's schema or decode with its own messages.
    for (rest, needles) in [
        // Closed envelopes: only the schema's members are accepted.
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"extensions\":{\"neo4j:index\":{}}}}",
            ["at /nodes/N/extensions: Additional properties are not allowed ('neo4j:index' was unexpected)"].as_slice(),
        ),
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"extensions\":{\"alias\":{}}}}}}",
            ["at /nodes/N/properties/p/extensions: Additional properties are not allowed ('alias' was unexpected)"].as_slice(),
        ),
        // A bad index type token, and a display payload missing `y`.
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"extensions\":{\"indexes\":{\"i\":{\"type\":\"NOPE\",\"labels\":[\"N\"],\"properties\":[]}}}}}",
            ["\"NOPE\" is not one of", "/nodes/N/extensions/indexes/i/type"].as_slice(),
        ),
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"extensions\":{\"display\":{\"x\":1}}}}",
            ["at /nodes/N/extensions/display: {\"x\":1} is not valid under any of the schemas listed in the 'oneOf' keyword"].as_slice(),
        ),
        // A bad `suggested` token, the 1.1.0 shape's new plain-boolean
        // column member (ADR-0487 §2), and an unknown table member.
        (
            ",\"extensions\":{\"data_source_tables\":{\"t\":{\"source\":\"csv\",\"columns\":[{\"suggested\":\"NOPE\"}]}}}",
            [
                "\"NOPE\" is not one of",
                "/extensions/data_source_tables/t/columns/0/suggested",
            ]
            .as_slice(),
        ),
        (
            ",\"extensions\":{\"data_source_tables\":{\"t\":{\"source\":\"csv\",\"columns\":[{\"nullable\":\"yes\"}]}}}",
            [
                "\"yes\" is not of type \"boolean\"",
                "/extensions/data_source_tables/t/columns/0/nullable",
            ]
            .as_slice(),
        ),
        (
            ",\"extensions\":{\"data_source_tables\":{\"t\":{\"source\":\"csv\",\"unknown\":1}}}",
            ["at /extensions/data_source_tables/t: Additional properties are not allowed ('unknown' was unexpected)"].as_slice(),
        ),
        // A node mapping without its `node` reference: the schema's
        // oneOf row is the first refusal.
        (
            ",\"extensions\":{\"data_source_mappings\":{\"m\":[{\"type\":\"NODE\",\"table\":\"t\",\"properties\":{}}]}}",
            ["at /extensions/data_source_mappings/m/0: {\"type\":\"NODE\",\"table\":\"t\",\"properties\":{}} is not valid under any of the schemas listed in the 'oneOf' keyword"].as_slice(),
        ),
        // The 1.0.0 key spellings are unknown members now (ADR-0487 §2).
        (
            ",\"extensions\":{\"tables\":{\"t\":{\"source\":\"csv\"}}}",
            ["at /extensions: Additional properties are not allowed ('tables' was unexpected)"].as_slice(),
        ),
        (
            ",\"extensions\":{\"mappings\":{}}",
            ["at /extensions: Additional properties are not allowed ('mappings' was unexpected)"].as_slice(),
        ),
        // `custom` is the one free-form member — but still an object,
        // and (the library's own rule, ADR-0744 §4) null-free.
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"extensions\":{\"custom\":[]}}}",
            ["at /nodes/N/extensions/custom: [] is not of type \"object\""].as_slice(),
        ),
        // The property display `name` member is removed in 2.0.0 —
        // this parse path's structural gate refuses it (ADR-0874 §2,
        // context item 1: the codec's set path instead drops it).
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"type\":\"STRING\",\"name\":\"x\"}}}}",
            [
                "at /nodes/N/properties/p: Additional properties are not allowed ('name' was unexpected)",
            ]
            .as_slice(),
        ),
        (
            ",\"extensions\":{\"custom\":{\"null_member\":null}}",
            ["Custom values cannot be null"].as_slice(),
        ),
        // A data-source mapping entry's `custom` (the 1.2.0 delta) is
        // the same null-free value domain.
        (
            ",\"extensions\":{\"data_source_mappings\":{\"m\":[{\"type\":\"QUERY\",\"table\":\"t\",\
             \"query\":\"RETURN 1\",\"depends_on\":\"\",\"custom\":{\"null_member\":null}}]}}",
            ["Custom values cannot be null"].as_slice(),
        ),
    ] {
        let text = refused(&json_doc(rest));
        for needle in needles {
            assert!(text.contains(needle), "{needle}: {text}");
        }
    }

    // `custom` is never interpreted beyond its value domain: an
    // arbitrary null-free object is accepted.
    let doc = parse_ontology_document(
        json_doc(",\"extensions\":{\"custom\":{\"anything\":[1,{\"nested\":true}]}}").as_bytes(),
    )
    .unwrap();
    assert!(!doc.extensions.custom.is_empty());
}
