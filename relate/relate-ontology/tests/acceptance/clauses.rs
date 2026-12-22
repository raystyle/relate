//! Per-clause validator fixtures on the published engine (ADR-0744 §4):
//! node/labels/property/relationship entries, `RelationshipTarget`,
//! id-keyed constraints and the value model. The structural refusals
//! are the published library's — its
//! embedded JSON Schema for the shapes, its core validation for the
//! cross-references — so the rows are the library's texts.

use relate_ontology::{
    parse_ontology_document, to_graph_type_body, to_json_sorted_string, to_json_string,
    to_yaml_string, ConstraintType, OntologyError, Value, PINNED_SCHEMA_URI,
};

use crate::support::{json_doc, neo4j_type_tokens, refused};

// ---------------------------------------------------------------------------
// Node entry and labels clauses
// ---------------------------------------------------------------------------

#[test]
fn node_entry_clause_fixtures() {
    // `label` shorthand, the `labels` object, or both when they agree.
    let doc = parse_ontology_document(
        json_doc(
            ",\"nodes\":{\
             \"shorthand\":{\"label\":\"Person\"},\
             \"object\":{\"labels\":{\"identifier\":\"Company\",\"implied\":[\"Org\"],\
                                \"optional\":[\"Vendor\"],\"extensions\":{\"custom\":{}}}},\
             \"both\":{\"label\":\"Same\",\"labels\":{\"identifier\":\"Same\"}},\
             \"display\":{\"label\":\"Display\",\
                          \"description\":\"d\",\"reference\":\"https://example.com/n\",\
                          \"aliases\":[\"Alias\"]}}",
        )
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(
        doc.nodes["shorthand"].labels.identifier.as_deref(),
        Some("Person")
    );
    assert_eq!(
        doc.nodes["object"].labels.identifier.as_deref(),
        Some("Company")
    );
    assert_eq!(doc.nodes["object"].labels.implied, ["Org"]);
    assert_eq!(doc.nodes["both"].labels.identifier.as_deref(), Some("Same"));
    assert_eq!(doc.nodes["display"].aliases, ["Alias"]);

    // A conflicting shorthand/identifier pair is carried, both members —
    // the library's rule (ADR-0744 §4), where the hand-rolled walk
    // refused it as ambiguous.
    let doc = parse_ontology_document(
        json_doc(",\"nodes\":{\"N\":{\"label\":\"A\",\"labels\":{\"identifier\":\"B\"}}}")
            .as_bytes(),
    )
    .expect("a conflicting label pair is carried");
    assert_eq!(doc.nodes["N"].label.as_deref(), Some("A"));
    assert_eq!(doc.nodes["N"].labels.identifier.as_deref(), Some("B"));

    // Node entries are closed and keyed by id; 1.1.0 carries no node
    // `name` member (ADR-0487 §2). The library's schema message names
    // the offending member and the object it sat on.
    for (rest, needle) in [
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"bogus\":1}}",
            "at /nodes/N: Additional properties are not allowed ('bogus' was unexpected)",
        ),
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"name\":\"N\"}}",
            "at /nodes/N: Additional properties are not allowed ('name' was unexpected)",
        ),
    ] {
        let text = refused(&json_doc(rest));
        assert!(text.contains(needle), "{needle}: {text}");
    }
}

#[test]
fn labels_clause_fixtures() {
    // Both the identifier and the arrays are optional; `identifier` is
    // nullable.
    let doc = parse_ontology_document(
        json_doc(
            ",\"nodes\":{\
             \"null-id\":{\"labels\":{\"identifier\":null}},\
             \"empty\":{\"labels\":{}},\
             \"arrays\":{\"labels\":{\"identifier\":\"I\",\"implied\":[],\"optional\":[]}}}",
        )
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(doc.nodes["null-id"].labels.identifier, None);
    assert_eq!(doc.nodes["empty"].labels.identifier, None);
    assert!(doc.nodes["arrays"].labels.implied.is_empty());

    // `labels` is closed and its arrays are string-only — the library's
    // schema messages.
    let text = refused(&json_doc(",\"nodes\":{\"N\":{\"labels\":{\"bogus\":1}}}"));
    assert!(
        text.contains(
            "at /nodes/N/labels: Additional properties are not allowed ('bogus' was unexpected)"
        ),
        "{text}"
    );
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"labels\":{\"implied\":[\"A\",1]}}}",
    ));
    assert!(
        text.contains("at /nodes/N/labels/implied/1: 1 is not of type \"string\""),
        "{text}"
    );
}

// ---------------------------------------------------------------------------
// Property clause and the closed Neo4jType vocabulary
// ---------------------------------------------------------------------------

#[test]
fn property_clause_fixtures() {
    // Every optional member in the shape, plus the nullable forms and
    // an empty property id (the schema sets no minimum length). The
    // property display `name` member is gone in 2.0.0 — carried by no
    // fixture here, refused by the closed-envelope table (ADR-0874 §2).
    let doc = parse_ontology_document(
        json_doc(
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\
             \"p\":{\"type\":\"STRING\",\"dimension\":null,\"must_exist\":true,\
                  \"unique\":null,\"key\":null,\"one_of\":[\"a\",\"b\"],\
                  \"aliases\":[\"P\",\"p1\"],\
                  \"reference\":\"r\",\
                  \"description\":\"d\",\"extensions\":{\"custom\":{\"x\":1}}},\
             \"\":{\"type\":\"ANY\"}}}}",
        )
        .as_bytes(),
    )
    .unwrap();
    let p = &doc.nodes["N"].properties["p"];
    // The set flag expanded: the property carries no flag, and the
    // decode added the derived `EXISTS` entry naming it.
    assert_eq!(p.must_exist, None);
    let derived = doc.nodes["N"]
        .constraints
        .values()
        .find(|c| c.r#type == ConstraintType::Exists)
        .expect("the must_exist flag became an EXISTS entry");
    assert_eq!(derived.properties, ["p"]);
    assert_eq!(p.dimension, None);
    assert_eq!(p.unique, None);
    // The property display `name` member is gone in 2.0.0 — the model
    // carries no field to assert (ADR-0874 §2).
    assert_eq!(p.aliases, ["P", "p1"]);
    assert_eq!(p.one_of, ["a", "b"]);
    assert!(doc.nodes["N"].properties.contains_key(""));

    // The pinned draft's `mustExist` is an unknown member; property
    // `aliases` is back in 1.1.0 and accepted (ADR-0487 §2).
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"mustExist\":true}}}}",
    ));
    assert!(
        text.contains("Additional properties are not allowed ('mustExist' was unexpected)"),
        "{text}"
    );

    // `one_of` items are strings only.
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"one_of\":[\"a\",1]}}}}",
    ));
    assert!(
        text.contains("at /nodes/N/properties/p/one_of/1: 1 is not of type \"string\""),
        "{text}"
    );

    // A non-array `one_of` is a type error on the field.
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"one_of\":\"a\"}}}}",
    ));
    assert!(
        text.contains("at /nodes/N/properties/p/one_of: \"a\" is not of type \"array\""),
        "{text}"
    );

    // Flags are nullable booleans; a non-boolean or a string dimension
    // is a type error on the field.
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"must_exist\":\"yes\"}}}}",
    ));
    assert!(
        text.contains(
            "at /nodes/N/properties/p/must_exist: \"yes\" is not of types \"boolean\", \"null\""
        ),
        "{text}"
    );
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\"p\":{\"dimension\":3.5}}}}",
    ));
    assert!(
        text.contains(
            "at /nodes/N/properties/p/dimension: 3.5 is not of types \"integer\", \"null\""
        ),
        "{text}"
    );
}

#[test]
fn neo4j_type_vocabulary_accepts_every_schema_token() {
    // Walk the vendored schema's `$defs.Neo4jType.enum`, the canonical
    // source this compilation unit can read. The length pin catches a
    // schema bump that changes the vocabulary.
    let tokens = neo4j_type_tokens();
    assert_eq!(tokens.len(), 39);
    for token in &tokens {
        let doc = parse_ontology_document(
            json_doc(&format!(
                ",\"nodes\":{{\"N\":{{\"label\":\"N\",\"properties\":{{\"p\":{{\"type\":\"{token}\"}}}}}}}}"
            ))
            .as_bytes(),
        )
        .unwrap_or_else(|e| panic!("{token}: {e}"));
        assert_eq!(
            doc.nodes["N"].properties["p"].r#type.as_str(),
            token.as_str()
        );
    }
}

#[test]
fn property_type_tokens_outside_the_closed_enum_fail() {
    // The draft's bare spellings and `BYTES` are gone; lower-case,
    // unions, nested lists and unknown tokens are rejected too — the
    // library's schema enum message (and, past the schema gate, its
    // serde message).
    for token in [
        "TIME",
        "DATETIME",
        "LOCALTIME",
        "LOCALDATETIME",
        "BYTES",
        "string",
        "STRINGY",
        "INTEGER | FLOAT",
        "LIST<LIST<STRING>>",
        "VECTOR<TIME>",
        "LIST<>",
        "",
    ] {
        let text = refused(&json_doc(&format!(
            ",\"nodes\":{{\"N\":{{\"label\":\"N\",\"properties\":{{\"p\":{{\"type\":\"{token}\"}}}}}}}}"
        )));
        assert!(
            text.contains("/nodes/N/properties/p/type"),
            "{token}: {text}"
        );
    }
}

// ---------------------------------------------------------------------------
// Relationship entry and RelationshipTarget clauses
// ---------------------------------------------------------------------------

#[test]
fn relationship_clause_fixtures() {
    // `type`, `from` and `to` are required (the published schema's
    // rule, restored by ADR-0744 §4 — ADR-0667's type-optional
    // relaxation is gone).
    for (missing, body) in [
        ("type", "\"from\":{\"node\":\"N\"},\"to\":{\"node\":\"N\"}"),
        ("from", "\"type\":\"R\",\"to\":{\"node\":\"N\"}"),
        ("to", "\"type\":\"R\",\"from\":{\"node\":\"N\"}"),
    ] {
        let text = refused(&json_doc(&format!(
            ",\"nodes\":{{\"N\":{{\"label\":\"N\"}}}},\"relationships\":{{\"R\":{{{body}}}}}"
        )));
        assert!(
            text.contains(&format!("\"{missing}\" is a required property")),
            "missing {missing}: {text}"
        );
        assert!(text.contains("/relationships/R"), "{text}");
    }

    // The empty-string `type` decodes and fails at the converter,
    // naming the entry.
    let doc = parse_ontology_document(
        json_doc(
            ",\"nodes\":{\"N\":{\"label\":\"N\"}},\"relationships\":\
             {\"R\":{\"type\":\"\",\"from\":{\"node\":\"N\"},\"to\":{\"node\":\"N\"}}}",
        )
        .as_bytes(),
    )
    .expect("the empty-string type is schema-valid");
    assert_eq!(doc.relationships["R"].r#type, "");
    let err = to_graph_type_body(&doc).expect_err("the converter is the empty-type gate");
    assert!(
        err.to_string()
            .contains("Ontology relationship 'R' has no type."),
        "{err}"
    );

    // Aliases, reference and description are carried; 1.1.0 carries no
    // relationship `name` member (ADR-0487 §2).
    let doc = parse_ontology_document(
        json_doc(
            ",\"nodes\":{\"N\":{\"label\":\"N\"}},\"relationships\":{\"R\":{\
             \"type\":\"R\",\"from\":{\"node\":\"N\"},\"to\":{\"node\":\"N\"},\
             \"aliases\":[\"A\"],\"reference\":\"r\",\"description\":\"d\"}}",
        )
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(doc.relationships["R"].aliases, ["A"]);

    // Relationship entries are closed; the 1.0.0 `name` spelling is
    // rejected as unknown.
    for (rest, needle) in [
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\"}},\"relationships\":{\"R\":{\
             \"type\":\"R\",\"from\":{\"node\":\"N\"},\"to\":{\"node\":\"N\"},\"bogus\":1}}",
            "at /relationships/R: Additional properties are not allowed ('bogus' was unexpected)",
        ),
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\"}},\"relationships\":{\"R\":{\
             \"type\":\"R\",\"from\":{\"node\":\"N\"},\"to\":{\"node\":\"N\"},\"name\":\"R\"}}",
            "at /relationships/R: Additional properties are not allowed ('name' was unexpected)",
        ),
    ] {
        let text = refused(&json_doc(rest));
        assert!(text.contains(needle), "{needle}: {text}");
    }
}

#[test]
fn relationship_target_clause_fixtures() {
    // Main requires no member: empty, node-only, label-only and nullable
    // counts are all accepted. A negative count is the library's core
    // validation's refusal (ADR-0744 §4), not a carried value.
    let doc = parse_ontology_document(
        json_doc(
            ",\"nodes\":{\"N\":{\"label\":\"N\"}},\"relationships\":{\
             \"empty\":{\"type\":\"E\",\"from\":{},\"to\":{}},\
             \"forms\":{\"type\":\"F\",\"from\":{\"node\":\"N\",\"label\":\"N\",\
                        \"count\":null},\
                       \"to\":{\"label\":\"Only\",\"min_count\":1,\"max_count\":null}},\
             \"exact\":{\"type\":\"X\",\"from\":{\"node\":\"N\",\"count\":2},\
                        \"to\":{\"node\":\"N\",\"max_count\":5}}}",
        )
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(doc.relationships["empty"].from.node, "");
    assert_eq!(doc.relationships["forms"].from.count, None);
    assert_eq!(doc.relationships["forms"].to.node, "");
    assert_eq!(doc.relationships["forms"].to.min_count, Some(1));
    assert_eq!(doc.relationships["exact"].from.count, Some(2));

    // The one cardinality conflict the model cannot represent is the
    // core validation's refusal: `count` with a range bound.
    for extra in ["\"min_count\":1", "\"max_count\":2"] {
        let text = refused(&json_doc(&format!(
            ",\"nodes\":{{\"N\":{{\"label\":\"N\"}}}},\"relationships\":{{\"R\":{{\"type\":\"R\",\
             \"from\":{{\"node\":\"N\",\"count\":1,{extra}}},\"to\":{{\"node\":\"N\"}}}}}}"
        )));
        assert!(
            text.contains("can't set both count and min/max count"),
            "{extra}: {text}"
        );
        assert!(text.contains("/relationships/R/from"), "{extra}: {text}");
    }

    // Targets are closed and counts are integers.
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\"}},\"relationships\":{\"R\":{\"type\":\"R\",\
         \"from\":{\"node\":\"N\",\"property\":\"p\"},\"to\":{\"node\":\"N\"}}}",
    ));
    assert!(
        text.contains("at /relationships/R/from: Additional properties are not allowed ('property' was unexpected)"),
        "{text}"
    );
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\"}},\"relationships\":{\"R\":{\"type\":\"R\",\
         \"from\":{\"node\":\"N\",\"count\":\"two\"},\"to\":{\"node\":\"N\"}}}",
    ));
    assert!(
        text.contains(
            "at /relationships/R/from/count: \"two\" is not of types \"integer\", \"null\""
        ),
        "{text}"
    );
}

// ---------------------------------------------------------------------------
// Constraint clause
// ---------------------------------------------------------------------------

#[test]
fn constraint_clause_fixtures() {
    // Id-keyed maps with the uppercase type enum, nullable name, an
    // empty property list on a non-existence kind and all four kinds;
    // one closed shape for both owners (ADR-0487 §2).
    let doc = parse_ontology_document(
        json_doc(
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{\
             \"a\":{\"type\":\"STRING\"},\"b\":{\"type\":\"INTEGER\"}},\
             \"constraints\":{\
             \"c-exists\":{\"type\":\"EXISTS\",\"properties\":[\"a\"],\
                          \"name\":null},\
             \"c-key\":{\"type\":\"KEY\",\"properties\":[\"a\",\"b\"],\
                       \"name\":\"c_key\"},\
             \"c-type\":{\"type\":\"PROPERTY_TYPE\",\"properties\":[\"a\"]},\
             \"c-unique\":{\"type\":\"UNIQUE\",\"properties\":[],\
                          \"extensions\":{\"custom\":{}}}}}}",
        )
        .as_bytes(),
    )
    .unwrap();
    let constraints = &doc.nodes["N"].constraints;
    assert_eq!(constraints["c-exists"].r#type, ConstraintType::Exists);
    assert_eq!(constraints["c-key"].r#type, ConstraintType::Key);
    assert_eq!(constraints["c-key"].properties, ["a", "b"]);
    assert_eq!(constraints["c-type"].r#type, ConstraintType::PropertyType);
    assert!(constraints["c-unique"].properties.is_empty());

    // Required members and the enum — the library's messages.
    for (missing, body) in [
        ("type", "\"properties\":[\"a\"]"),
        ("properties", "\"type\":\"UNIQUE\""),
    ] {
        let text = refused(&json_doc(&format!(
            ",\"nodes\":{{\"N\":{{\"label\":\"N\",\"constraints\":{{\"c\":{{{body}}}}}}}}}"
        )));
        assert!(
            text.contains(&format!("\"{missing}\" is a required property")),
            "missing {missing}: {text}"
        );
    }
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\",\"constraints\":{\"c\":{\"type\":\"mandatory\",\"properties\":[\"p\"]}}}}",
    ));
    assert!(
        text.contains("\"mandatory\" is not one of")
            && text.contains("at /nodes/N/constraints/c/type"),
        "{text}"
    );

    // The draft's array-of-objects and `constraint_type` are gone.
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\",\"constraints\":[{\"type\":\"KEY\",\"properties\":[\"a\"]}]}}",
    ));
    assert!(
        text.contains("at /nodes/N/constraints: [{\"type\":\"KEY\",\"properties\":[\"a\"]}] is not of type \"object\""),
        "{text}"
    );
    let text = refused(&json_doc(
        ",\"nodes\":{\"N\":{\"label\":\"N\",\"constraints\":{\"c\":{\"constraint_type\":\"key\",\"properties\":[\"a\"]}}}}",
    ));
    // The schema's first row names the missing required `type` member
    // the draft spelling displaced.
    assert!(
        text.contains("at /nodes/N/constraints/c: \"type\" is a required property"),
        "{text}"
    );

    // No constraint owner has a `label` member in 1.1.0: the node
    // constraint lost it with the 1.0.0 → 1.1.0 bump (ADR-0487 §2), and
    // relationship constraints never had one.
    for (rest, needle) in [
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\",\"constraints\":{\"c\":{\"type\":\"UNIQUE\",\"properties\":[\"a\"],\"label\":\"N\"}}}}",
            "at /nodes/N/constraints/c: Additional properties are not allowed ('label' was unexpected)",
        ),
        (
            ",\"nodes\":{\"N\":{\"label\":\"N\"}},\"relationships\":{\"R\":{\"type\":\"R\",\
             \"from\":{\"node\":\"N\"},\"to\":{\"node\":\"N\"},\
             \"constraints\":{\"c\":{\"type\":\"UNIQUE\",\"properties\":[\"a\"],\"label\":\"N\"}}}}",
            "at /relationships/R/constraints/c: Additional properties are not allowed ('label' was unexpected)",
        ),
    ] {
        let text = refused(&json_doc(rest));
        assert!(text.contains(needle), "{needle}: {text}");
    }
}

// ---------------------------------------------------------------------------
// Value-model restrictions (ADR-0227 §4)
// ---------------------------------------------------------------------------

#[test]
fn constructs_outside_the_value_model_are_rejected() {
    // Non-string mapping key.
    let err = parse_ontology_document(b"{? [1]: x}").unwrap_err();
    assert!(err.to_string().contains("non-string"), "{err}");

    // Custom tag.
    let yaml = format!("schema: !custom {PINNED_SCHEMA_URI}\nid: t\nversion: \"1\"\n");
    let err = parse_ontology_document(yaml.as_bytes()).unwrap_err();
    assert!(err.to_string().contains("tag"), "{err}");

    // Non-finite float.
    let yaml = format!("schema: {PINNED_SCHEMA_URI}\nid: t\nversion: \"1\"\ndescription: .inf\n");
    let err = parse_ontology_document(yaml.as_bytes()).unwrap_err();
    assert!(err.to_string().contains("non-finite"), "{err}");

    // Multi-document YAML.
    let yaml = format!("schema: {PINNED_SCHEMA_URI}\nid: t\nversion: \"1\"\n---\nid: other\n");
    let err = parse_ontology_document(yaml.as_bytes()).unwrap_err();
    assert!(err.to_string().contains("single YAML document"), "{err}");

    // Garbage.
    let err = parse_ontology_document(b"{ not json [").unwrap_err();
    assert!(matches!(err, OntologyError::Syntax { .. }), "{err}");
}

/// The serializer-side twin of the parse-side non-finite refusal above:
/// `Value::Float` is publicly constructible, so a hand-built NaN must
/// fail the Result-returning serializers typed, not panic the expect
/// guards — the value-model restriction enforced at the layer a
/// hand-built value can reach.
#[test]
fn hand_built_non_finite_floats_fail_serialization_typed_not_panic() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let value = Value::Float(bad);
        let err = to_json_string(&value).unwrap_err();
        assert!(
            err.to_string().contains("non-finite"),
            "names the non-finite rule: {err}"
        );
        assert!(to_yaml_string(&value).is_err());
        assert!(to_json_sorted_string(&value).is_err());
    }
    // A finite float serializes.
    assert!(to_json_string(&Value::Float(1.5)).is_ok());
}
