//! The vendored fixtures: the authored 1.1.0-shape example (accepted by
//! the gate's read range, re-stamped at decode, ADR-0744 §2) and the
//! published 2.0.0 schema it validates against (ADR-0364 §2/§6,
//! ADR-0487 §2/§4, ADR-0874) — on the
//! published model since ADR-0744 §4, which also re-pins the fixture's
//! declarations the library's core validation now refuses (an empty
//! existence-constraint property list, a negative endpoint count, a
//! `pattern`+`one_of` pair, a mapping key the mapped element does not
//! declare, a null inside a `custom` payload).

use relate_ontology::{
    parse_ontology_document, ConstraintType, CustomValue, Neo4jType, PINNED_SCHEMA_URI,
};

use crate::support::{neo4j_type_tokens, vendored_schema, EXAMPLE_JSON};

// ---------------------------------------------------------------------------
// Vendored fixtures
// ---------------------------------------------------------------------------

#[test]
fn vendored_example_document_validates() {
    let doc = parse_ontology_document(EXAMPLE_JSON.as_bytes()).expect("example validates");
    assert_eq!(doc.schema, PINNED_SCHEMA_URI);
    assert_eq!(doc.id, "relate-ontology-example");
    assert_eq!(doc.version, "1");
    assert_eq!(doc.name, "Relate 1.1.0 validator example");
    assert!(!doc.description.is_empty());

    // Nodes in document order; the map key is the element identity.
    let node_keys: Vec<&str> = doc.nodes.keys().map(String::as_str).collect();
    assert_eq!(
        node_keys,
        ["person", "movie", "no-identifier", "type-showcase"]
    );
    let person = &doc.nodes["person"];
    assert_eq!(person.labels.identifier.as_deref(), Some("Person"));
    assert_eq!(person.aliases, ["Individual"]);
    let prop_ids: Vec<&str> = person.properties.keys().map(String::as_str).collect();
    assert_eq!(
        prop_ids,
        [
            "id",
            "name",
            "email",
            "score",
            "location",
            "embedding",
            "tags",
            ""
        ]
    );
    assert_eq!(person.properties["id"].r#type, Neo4jType::String);
    // The example's pre-2.0.0 shape carried property display `name`s
    // ("Identifier" here); the member is gone in 2.0.0 — this parse
    // path's structural gate refuses it, the codec's set path drops
    // it — and the fixture no longer carries one (ADR-0874 §2, the
    // closed-envelope table carries the parse path's refusal row).
    assert_eq!(person.properties["name"].one_of, ["Ada", "Grace", "Linus"]);
    // Nullable flags and dimensions are carried as `None`, not defaults.
    assert_eq!(person.properties["score"].dimension, None);
    assert_eq!(person.properties["score"].must_exist, None);

    // Every constraint type of the spec's enum appears in the authored
    // example — the document's explicit entries first, then the
    // decode-derived flag entries in property order (the person's `id`
    // key, `name` unique and existence, `email` unique).
    let kinds: Vec<ConstraintType> = person.constraints.values().map(|c| c.r#type).collect();
    assert_eq!(
        kinds,
        [
            ConstraintType::Key,
            ConstraintType::Exists,
            ConstraintType::Unique,
            ConstraintType::PropertyType,
            ConstraintType::Exists,
            ConstraintType::Key,
            ConstraintType::Unique,
            ConstraintType::Exists,
            ConstraintType::Unique,
        ]
    );
    assert!(person.constraints.contains_key("person-id-key"));
    assert_eq!(person.constraints["person-name-exists"].name, None);
    assert_eq!(
        person.constraints["person-email-exists"].properties,
        ["email"]
    );

    // A node with a null identifier: spec-valid, `apply` is the loud gate.
    assert_eq!(doc.nodes["no-identifier"].labels.identifier, None);

    // The labels-object form; 1.1.0 carries no node `name` member.
    let movie = &doc.nodes["movie"];
    assert_eq!(movie.labels.identifier.as_deref(), Some("Movie"));
    assert_eq!(movie.labels.implied, ["Media"]);
    assert_eq!(movie.labels.optional, ["Classic"]);

    // Every Neo4jType token is pinned by the type-showcase node.
    let showcase = &doc.nodes["type-showcase"];
    assert_eq!(showcase.properties.len(), 39);

    // Relationships and `RelationshipTarget` forms, in document order.
    let rel_keys: Vec<&str> = doc.relationships.keys().map(String::as_str).collect();
    assert_eq!(
        rel_keys,
        ["acted-in", "label-only", "empty-targets", "produced"]
    );
    let acted_in = &doc.relationships["acted-in"];
    assert_eq!(acted_in.r#type, "ACTED_IN");
    assert_eq!(acted_in.from.node, "person");
    assert_eq!(acted_in.from.min_count, Some(0));
    assert_eq!(acted_in.to.count, None);
    let label_only = &doc.relationships["label-only"];
    assert_eq!(label_only.from.node, "");
    assert_eq!(label_only.from.label, "Person");
    let empty = &doc.relationships["empty-targets"];
    assert_eq!(empty.from.node, "");
    assert_eq!(empty.to.min_count, Some(0));
    let produced = &doc.relationships["produced"];
    assert_eq!(produced.from.count, Some(2));
    assert_eq!(produced.to.min_count, Some(1));
    assert_eq!(produced.to.max_count, Some(5));

    // Extension payloads ride the typed model, in source order; there is
    // no second value-tree carrier.
    let extensions = &person.extensions;
    let indexes = &extensions.indexes;
    let index_ids: Vec<&str> = indexes.keys().map(String::as_str).collect();
    assert_eq!(
        index_ids,
        [
            "person-range",
            "person-text",
            "person-lookup",
            "person-fulltext",
            "person-point",
            "person-vector"
        ]
    );
    assert_eq!(indexes["person-range"].r#type.as_str(), "RANGE");
    assert!(extensions.display.is_some());
    assert_eq!(
        extensions.custom.get("owner"),
        Some(&CustomValue::String("relate".to_owned()))
    );

    let document_extensions = &doc.extensions;
    let tables: Vec<&str> = document_extensions
        .data_source_tables
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(tables, ["people", "movies"]);
    assert!(document_extensions
        .data_source_mappings
        .contains_key("import"));
    assert!(document_extensions.custom.contains_key("owner"));
}

#[test]
fn vendored_schema_is_the_published_2_0_0_schema() {
    let schema = vendored_schema();
    assert_eq!(schema["$id"], PINNED_SCHEMA_URI);
    let required: Vec<&str> = schema["required"]
        .as_array()
        .expect("the schema's required list is an array")
        .iter()
        .map(|v| v.as_str().expect("every required member is a string"))
        .collect();
    assert_eq!(required, ["schema", "version", "id"]);
    assert_eq!(schema["properties"]["version"]["type"], "string");
    let tokens = neo4j_type_tokens();
    assert_eq!(tokens.len(), 39);
    assert_eq!(
        schema["$defs"]["RelationshipTarget"]["required"],
        serde_json::json!([])
    );
    // The 1.1.0 shape deltas (ADR-0487 §2): node and relationship entries
    // carry no `name`, property entries regain `aliases`, constraints of
    // both owners share one `label`-less closed shape, and the document
    // extensions use the `data_source_*` spellings.
    for (def, member, present) in [
        ("Node", "name", false),
        ("Relationship", "name", false),
        ("Property", "aliases", true),
        ("NodeConstraint", "label", false),
        ("RelationshipConstraint", "label", false),
        // The 1.2.0 delta: every data-source mapping entry — node,
        // relationship and query — carries a `custom` map, the same
        // closed-value payload the document-level `custom` takes.
        ("NODE", "custom", true),
        ("RELATIONSHIP", "custom", true),
        ("QUERY", "custom", true),
        // The 2.0.0 deltas (ADR-0874): the property display `name`
        // member is removed; mapping entries identify by properties or
        // columns, with relationship endpoints identified by
        // `IdentifierMapping`; every extension envelope — document,
        // node and relationship — carries `tools`.
        ("Property", "name", false),
        ("NODE", "identifying_properties", true),
        ("NODE", "identifying_columns", true),
        ("RELATIONSHIP", "from_node_identifier", true),
        ("GraphModelExtensions", "tools", true),
        ("NodeExtensions", "tools", true),
        ("RelationshipExtensions", "tools", true),
    ] {
        let properties = schema["$defs"][def]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("$defs.{def}.properties is an object"));
        assert_eq!(
            properties.contains_key(member),
            present,
            "$defs.{def}.{member}"
        );
    }
    let mut document_extensions: Vec<&str> = schema["$defs"]["GraphModelExtensions"]["properties"]
        .as_object()
        .expect("$defs.GraphModelExtensions.properties is an object")
        .keys()
        .map(String::as_str)
        .collect();
    document_extensions.sort_unstable();
    assert_eq!(
        document_extensions,
        [
            "custom",
            "data_source_mappings",
            "data_source_tables",
            "tools"
        ]
    );
}
