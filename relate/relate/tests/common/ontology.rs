//! The `db.ontology.*` preview opt-in and document helpers.

/// Opt this test process into the `ontology` preview feature (ADR-0378)
/// through `RELATE_PREVIEW` — process-wide and permanent, so a file that
/// calls it stays its own test binary (docs/testing/test-binaries.md).
/// Only the suite pinning the environment-variable path itself calls this;
/// every other ontology suite opts in per open through [`options`].
pub fn preview_ontology() {
    relate_test_support::preview::preview_ontology();
}

/// Default open options plus the `ontology` preview opt-in for this open
/// only (`OpenOptions.preview`, ADR-0719): the per-database form that lets
/// an ontology suite share the `integration` binary, built by the
/// registry's one gated-fixture constructor.
pub fn options() -> relate::OpenOptions {
    super::fixtures::preview_options(&[relate::PreviewFeature::Ontology])
}

/// `opts` with the `ontology` preview feature added to its preview set —
/// for a suite that already carries a codec or store option value, which
/// [`options`] would replace.
pub fn with_ontology(opts: relate::OpenOptions) -> relate::OpenOptions {
    relate::OpenOptions {
        preview: opts.preview.with_feature(relate::PreviewFeature::Ontology),
        ..opts
    }
}

/// The Relate-authored Ontology Graph Spec 1.1.0 example
/// (`relate-ontology/schema/example.json`, the published shape
/// ADR-0487 §1 pins) — the shared valid document the `db.ontology.*`
/// fixtures pass as `$ontology`. `set` validates it; `apply` refuses the
/// constructs the derived graph cannot express, which the fixtures that
/// need `apply` assert on rather than rely on.
pub const ONTOLOGY_DOC: &str = include_str!("../../../relate-ontology/schema/example.json");

/// The movies fixture (ADR-0667): the apply-delta document whose graph
/// type derives 21 constraints and whose conversion skips the seven
/// decorative members.
pub const MOVIES: &str = include_str!("../../../relate-ontology/schema/movies.json");

/// A small valid document as pretty-printed JSON — the family's shared
/// small fixture. `DOC_YAML` in `ontology_procedures.rs` denotes the same
/// document, and the codec's canonical form of either is byte-identical.
pub const DOC_JSON: &str = r#"{
  "schema": "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json",
  "id": "twin",
  "version": "1",
  "name": "Twin",
  "nodes": {
    "Person": {
      "label": "Person",
      "properties": {
        "id": { "type": "STRING", "key": true },
        "tags": { "type": "LIST<STRING>" }
      }
    }
  },
  "relationships": {
    "KNOWS": {
      "type": "KNOWS",
      "from": { "node": "Person" },
      "to": { "node": "Person", "max_count": 5 }
    }
  }
}"#;

/// The codec's canonical JSON of `doc` — the stored form every `set`
/// converges to, computed once per fixture so the storage assertions are
/// byte-exact.
pub fn canonical(doc: &str) -> String {
    relate_ontology::canonicalize_ontology_document(doc.as_bytes()).unwrap()
}

/// The retired 1.0.0 main URI, the older released version's canonical
/// URI — this test tree's own named fixture for the read-range gate's
/// acceptance leg (the crate keeps the released list internal).
pub const RETIRED_MAIN_URI: &str = "https://neo4j.com/docs/ontology-graph-spec/1.0.0/schema.json";

/// The older-released-URI twin of a fixture document: the latest
/// canonical URI swapped for the retired one — the substitution
/// asserted, so a fixture without its latest-URI spelling fails loudly
/// instead of silently testing the same URI twice.
pub fn older_released(doc: &str, older_uri: &str) -> String {
    let older = doc.replace(
        &format!("\"{}\"", relate_ontology::PINNED_SCHEMA_URI),
        &format!("\"{older_uri}\""),
    );
    assert_ne!(older, doc, "the fixture carries the latest canonical URI");
    older
}

/// `CALL db.ontology.set($ontology)` with `doc` — Result-returning, so a
/// test can assert on the error text of a refused document as well as on
/// a successful set.
pub fn set_doc(conn: &mut relate::Connection, doc: &str) -> relate::Result<relate::QueryResult> {
    conn.query_with_params(
        "CALL db.ontology.set($ontology)",
        std::collections::BTreeMap::from([(
            "ontology".to_string(),
            relate::Value::String(doc.into()),
        )]),
    )
}

/// The single `ontology` cell of a `db.ontology.get` query, which must
/// succeed with exactly one row.
pub fn get_doc(conn: &mut relate::Connection, cypher: &str) -> relate::Value {
    let result = conn.query(cypher).unwrap();
    assert_eq!(result.header.columns, ["ontology"]);
    assert_eq!(result.rows.len(), 1);
    result.rows[0][0].clone()
}

/// The one read of the current graph type's specification.
pub const SHOW_SPEC: &str = "SHOW CURRENT GRAPH TYPE YIELD specification RETURN specification";

/// Assert the current graph type is empty (`{}`): every apply path (refused,
/// rolled back, or one that empties the type) must leave `{}`. `context`
/// names the case in the failure message.
pub fn assert_graph_type_is_empty(conn: &mut relate::Connection, context: &str) {
    assert_eq!(
        super::rows::scalar_one(conn, SHOW_SPEC),
        relate::Value::String("{}".into()),
        "{context}"
    );
}

/// `db.ontology.apply`'s one result row (ADR-0667, revised by ADR-0826):
/// the applied model's name else id, the created and dropped counts,
/// and the structured skip reports — one map per skipped part, in the
/// row's order (sorted by message, as the converter reports them).
/// A named row, so the two counts cannot swap silently.
pub struct ApplyRow {
    pub ontology: String,
    pub created: i64,
    pub dropped: i64,
    pub skipped: Vec<relate::Value>,
}

/// Read `db.ontology.apply`'s one result row (ADR-0667, revised by
/// ADR-0826) as the named [`ApplyRow`].
pub fn apply_row(conn: &mut relate::Connection) -> ApplyRow {
    let result = conn
        .query(
            "CALL db.ontology.apply() \
             YIELD ontology, constraintsCreated, constraintsDropped, skipped",
        )
        .unwrap();
    assert_eq!(result.rows.len(), 1, "apply answers exactly one row");
    let row = &result.rows[0];
    ApplyRow {
        ontology: row[0].as_string().unwrap().to_string(),
        created: row[1].as_int().unwrap(),
        dropped: row[2].as_int().unwrap(),
        skipped: skip_reports(&row[3]),
    }
}

/// One skip report's field — the one destructure every report reader
/// starts from, carrying the invariant's single panic text; the field
/// read is the caller's.
fn report_field<'a>(report: &'a relate::Value, field: &str) -> Option<&'a relate::Value> {
    let relate::Value::Map(map) = report else {
        panic!("a skip report is a map, got {report:?}")
    };
    map.get(field)
}

/// One report cell's string field — `message`, `kind` or `element`.
fn report_string(report: &relate::Value, field: &str) -> String {
    report_field(report, field)
        .and_then(relate::Value::as_string)
        .unwrap_or_else(|| panic!("every report carries a {field}, got {report:?}"))
        .to_string()
}

/// The report whose `message` is exactly `message` — the find-and-expect
/// lookup the apply assertions share.
pub fn report_with_message<'a>(reports: &'a [relate::Value], message: &str) -> &'a relate::Value {
    reports
        .iter()
        .find(|report| report_string(report, "message") == message)
        .unwrap_or_else(|| panic!("no report with message '{message}'"))
}

/// The structured skip reports of the apply row's `skipped` cell
/// (ADR-0826) — one map value per skipped part, every entry checked a
/// map once here.
pub fn skip_reports(value: &relate::Value) -> Vec<relate::Value> {
    let relate::Value::List(items) = value else {
        panic!("expected a LIST<MAP<STRING, ANY>>, got {value:?}")
    };
    for item in items.iter() {
        assert!(
            matches!(item, relate::Value::Map(_)),
            "a skip report is a map, got {item:?}"
        );
    }
    items.to_vec()
}

/// One skip report's `message` string — the report's human-readable
/// cell, read by the message-order assertions.
pub fn skip_message(report: &relate::Value) -> String {
    report_string(report, "message")
}

/// One skip report's `kind` string — the closed vocabulary's token.
pub fn skip_kind(report: &relate::Value) -> String {
    report_string(report, "kind")
}

/// One skip report's `element` and `property` cells — the property
/// `None` when the map answers null (an element-level report).
pub fn skip_element_and_property(report: &relate::Value) -> (String, Option<String>) {
    let element = report_string(report, "element");
    let property = match report_field(report, "property") {
        Some(relate::Value::String(property)) => Some(property.to_string()),
        // An element-level report answers an explicit null — an absent
        // key is a producer that stopped emitting the cell, loud here.
        Some(relate::Value::Null) => None,
        None => panic!("every report carries a property, got {report:?}"),
        Some(other) => panic!("a report's property is a string or null, got {other:?}"),
    };
    (element, property)
}

/// The strings of a LIST<STRING> result cell.
pub fn string_list(value: &relate::Value) -> Vec<String> {
    let relate::Value::List(items) = value else {
        panic!("expected a LIST<STRING>, got {value:?}")
    };
    items
        .iter()
        .map(|item| item.as_string().expect("a string item").to_string())
        .collect()
}
