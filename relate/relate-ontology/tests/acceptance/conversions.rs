//! JSON/YAML equivalence and the `db.ontology.get` format conversions
//! (ADR-0227 §3, ADR-0364 §2) — on the published engine's canonical
//! form (ADR-0744 §4): the canonical JSON is the library's compact
//! encode, and both `get` directions render the stored bytes through
//! Relate's own serializers.

use relate_ontology::{
    canonicalize_ontology_document, detect_format, parse_ontology_document,
    render_ontology_document, DocumentFormat,
};

// ---------------------------------------------------------------------------
// JSON / YAML equivalence
// ---------------------------------------------------------------------------

const TWIN_JSON: &str = concat!(
    "{\"schema\":\"https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\",",
    "\"id\":\"twin\",\"version\":\"1\",\"name\":\"Twin\",",
    "\"nodes\":{\"Person\":{\"label\":\"Person\",\"properties\":{",
    "\"id\":{\"type\":\"STRING\",\"key\":true},",
    "\"tags\":{\"type\":\"LIST<STRING>\"}}}},",
    "\"relationships\":{\"KNOWS\":{\"type\":\"KNOWS\",",
    "\"from\":{\"node\":\"Person\"},",
    "\"to\":{\"node\":\"Person\",\"max_count\":5}}}}"
);

const TWIN_YAML: &str = "\
schema: https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json
id: twin
version: \"1\"
name: Twin
nodes:
  Person:
    label: Person
    properties:
      id:
        type: STRING
        key: true
      tags:
        type: LIST<STRING>
relationships:
  KNOWS:
    type: KNOWS
    from:
      node: Person
    to:
      node: Person
      max_count: 5
";

#[test]
fn json_and_yaml_forms_validate_to_the_same_model() {
    let from_json = parse_ontology_document(TWIN_JSON.as_bytes()).unwrap();
    let from_yaml = parse_ontology_document(TWIN_YAML.as_bytes()).unwrap();
    assert_eq!(from_json, from_yaml);
    assert_eq!(from_yaml.version, "1");
}

#[test]
fn stored_format_sniff() {
    assert_eq!(detect_format(TWIN_JSON.as_bytes()), DocumentFormat::Json);
    assert_eq!(detect_format(TWIN_YAML.as_bytes()), DocumentFormat::Yaml);
    assert_eq!(DocumentFormat::Json.as_str(), "json");
    assert_eq!(DocumentFormat::Yaml.as_str(), "yaml");
}

// ---------------------------------------------------------------------------
// Round trips and format conversion
// ---------------------------------------------------------------------------

/// A spec-shape document exercising floats, nested payloads, empty
/// containers and strings that need quoting.
const ROUNDTRIP_JSON: &str = concat!(
    "{\"schema\":\"https://neo4j.com/docs/ontology-graph-spec/1.1.0/schema.json\",",
    "\"id\":\"roundtrip\",\"version\":\"2.10\",\"name\":\"Round Trip\",",
    "\"description\":\"colon: and newline\\ninside\",",
    "\"nodes\":{\"N\":{\"label\":\"N\",\"properties\":{",
    "\"p\":{\"type\":\"VECTOR<FLOAT>\",\"dimension\":3,\"one_of\":[\"x\",\"y\"],",
    "\"extensions\":{\"custom\":{\"list\":[],\"obj\":{},\"score\":0.5}}}}}},",
    "\"relationships\":{\"R\":{\"type\":\"R\",\"from\":{\"node\":\"N\",\"count\":0},",
    "\"to\":{\"node\":\"N\",\"min_count\":1,\"max_count\":2}}}}"
);

#[test]
fn the_canonical_form_is_a_fixed_point() {
    let canonical = canonicalize_ontology_document(ROUNDTRIP_JSON.as_bytes())
        .expect("the round-trip document canonicalizes");
    // The canonical form re-canonicalizes to itself: the library's own
    // encode property, pinned here on the exact bytes.
    assert_eq!(
        canonicalize_ontology_document(canonical.as_bytes()).unwrap(),
        canonical
    );
    // And the emitted JSON re-parses to the same model.
    let doc = parse_ontology_document(ROUNDTRIP_JSON.as_bytes()).unwrap();
    assert_eq!(parse_ontology_document(canonical.as_bytes()).unwrap(), doc);
}

#[test]
fn yaml_round_trip_is_a_fixpoint() {
    let canonical = canonicalize_ontology_document(TWIN_YAML.as_bytes()).unwrap();
    let yaml = render_ontology_document(canonical.as_bytes(), DocumentFormat::Yaml).unwrap();
    let reparsed = parse_ontology_document(yaml.as_bytes()).unwrap();
    assert_eq!(
        parse_ontology_document(canonical.as_bytes()).unwrap(),
        reparsed
    );
    assert_eq!(
        render_ontology_document(yaml.as_bytes(), DocumentFormat::Yaml).unwrap(),
        yaml
    );
}

/// The canonical JSON's root keys, in order.
fn root_keys(text: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(text).expect("canonical JSON parses");
    value
        .as_object()
        .expect("the canonical root is an object")
        .keys()
        .cloned()
        .collect()
}

#[test]
fn json_to_yaml_conversion_preserves_the_model_and_key_order() {
    let canonical = canonicalize_ontology_document(ROUNDTRIP_JSON.as_bytes()).unwrap();
    let yaml = render_ontology_document(canonical.as_bytes(), DocumentFormat::Yaml).unwrap();
    // The canonical member order is the schema's — the library's struct
    // order, the same for every document — and the YAML render carries
    // it through (its top-level keys read back in the same order).
    assert_eq!(
        root_keys(&canonical),
        [
            "schema",
            "version",
            "id",
            "name",
            "description",
            "nodes",
            "relationships"
        ]
    );
    let body = yaml.strip_prefix("---\n").unwrap_or(&yaml);
    let yaml_keys: Vec<String> = body
        .lines()
        .filter(|line| !line.starts_with(' ') && !line.is_empty())
        .filter_map(|line| line.split_once(':').map(|(key, _)| key.trim().to_owned()))
        .collect();
    assert_eq!(
        yaml_keys,
        [
            "schema",
            "version",
            "id",
            "name",
            "description",
            "nodes",
            "relationships"
        ]
    );
    // Both `get` directions reproduce the canonical JSON byte-for-byte,
    // so a JSON → YAML → JSON conversion is lossless (key order
    // included).
    assert_eq!(
        render_ontology_document(yaml.as_bytes(), DocumentFormat::Json).unwrap(),
        canonical
    );
}

#[test]
fn yaml_to_json_conversion_preserves_the_model_and_key_order() {
    let canonical = canonicalize_ontology_document(TWIN_YAML.as_bytes()).unwrap();
    let yaml = render_ontology_document(canonical.as_bytes(), DocumentFormat::Yaml).unwrap();
    assert_eq!(
        root_keys(&canonical),
        ["schema", "version", "id", "name", "nodes", "relationships"]
    );
    // And the YAML written back from the canonical form is a fixpoint.
    assert_eq!(
        render_ontology_document(yaml.as_bytes(), DocumentFormat::Yaml).unwrap(),
        yaml
    );
}

#[test]
fn sorted_canonical_json_for_payloads() {
    let value = relate_ontology::Value::Object(
        [
            ("b".to_owned(), relate_ontology::Value::Integer(1)),
            ("a".to_owned(), relate_ontology::Value::Boolean(true)),
        ]
        .into_iter()
        .collect(),
    );
    assert_eq!(
        relate_ontology::to_json_sorted_string(&value).unwrap(),
        "{\"a\":true,\"b\":1}"
    );
}
