//! ADR-0878: a blocked `CREATE` of an index or constraint reports the
//! reference's error class — chosen by whether the name or only the schema
//! collided and by what holds it. One row per (existing object, create kind,
//! name) cell, measured on a real Neo4j over the same statement shapes.

use super::common::fixtures::connection;

fn statement(kind: &str, name: &str) -> String {
    match kind {
        "range" => format!("CREATE INDEX `{name}` FOR (s:Signal) ON (s.name)"),
        "text" => format!("CREATE TEXT INDEX `{name}` FOR (s:Signal) ON (s.name)"),
        "point" => format!("CREATE POINT INDEX `{name}` FOR (s:Signal) ON (s.name)"),
        "fulltext" => format!("CREATE FULLTEXT INDEX `{name}` FOR (s:Signal) ON EACH [s.name]"),
        "vector" => format!(
            "CREATE VECTOR INDEX `{name}` FOR (s:Signal) ON (s.name) OPTIONS \
             {{indexConfig: {{`vector.dimensions`: 4, `vector.similarity_function`: 'cosine'}}}}"
        ),
        "lookup" => format!("CREATE LOOKUP INDEX `{name}` FOR (s) ON EACH labels(s)"),
        "unique" => format!("CREATE CONSTRAINT `{name}` FOR (s:Signal) REQUIRE s.name IS UNIQUE"),
        other => panic!("unknown kind {other}"),
    }
}

/// (existing kind, create kind, create under another name, expected class)
const CELLS: &[(&str, &str, bool, &str)] = &[
    ("range", "range", false, "EquivalentSchemaRuleAlreadyExists"),
    ("range", "range", true, "IndexAlreadyExists"),
    ("range", "text", false, "IndexWithNameAlreadyExists"),
    ("range", "point", false, "IndexWithNameAlreadyExists"),
    ("range", "fulltext", false, "IndexWithNameAlreadyExists"),
    ("range", "vector", false, "IndexWithNameAlreadyExists"),
    ("range", "lookup", false, "IndexWithNameAlreadyExists"),
    ("range", "unique", false, "IndexWithNameAlreadyExists"),
    ("range", "unique", true, "IndexAlreadyExists"),
    ("text", "range", false, "IndexWithNameAlreadyExists"),
    ("text", "text", false, "EquivalentSchemaRuleAlreadyExists"),
    ("text", "text", true, "IndexAlreadyExists"),
    ("text", "point", false, "IndexWithNameAlreadyExists"),
    ("text", "fulltext", false, "IndexWithNameAlreadyExists"),
    ("text", "vector", false, "IndexWithNameAlreadyExists"),
    ("text", "lookup", false, "IndexWithNameAlreadyExists"),
    ("text", "unique", false, "IndexWithNameAlreadyExists"),
    ("point", "range", false, "IndexWithNameAlreadyExists"),
    ("point", "text", false, "IndexWithNameAlreadyExists"),
    ("point", "point", false, "EquivalentSchemaRuleAlreadyExists"),
    ("point", "point", true, "IndexAlreadyExists"),
    ("point", "fulltext", false, "IndexWithNameAlreadyExists"),
    ("point", "vector", false, "IndexWithNameAlreadyExists"),
    ("point", "lookup", false, "IndexWithNameAlreadyExists"),
    ("point", "unique", false, "IndexWithNameAlreadyExists"),
    ("fulltext", "range", false, "IndexWithNameAlreadyExists"),
    ("fulltext", "text", false, "IndexWithNameAlreadyExists"),
    ("fulltext", "point", false, "IndexWithNameAlreadyExists"),
    (
        "fulltext",
        "fulltext",
        false,
        "EquivalentSchemaRuleAlreadyExists",
    ),
    ("fulltext", "fulltext", true, "IndexAlreadyExists"),
    ("fulltext", "vector", false, "IndexWithNameAlreadyExists"),
    ("fulltext", "lookup", false, "IndexWithNameAlreadyExists"),
    ("fulltext", "unique", false, "IndexWithNameAlreadyExists"),
    ("vector", "range", false, "IndexWithNameAlreadyExists"),
    ("vector", "text", false, "IndexWithNameAlreadyExists"),
    ("vector", "point", false, "IndexWithNameAlreadyExists"),
    ("vector", "fulltext", false, "IndexWithNameAlreadyExists"),
    (
        "vector",
        "vector",
        false,
        "EquivalentSchemaRuleAlreadyExists",
    ),
    ("vector", "vector", true, "IndexAlreadyExists"),
    ("vector", "lookup", false, "IndexWithNameAlreadyExists"),
    ("vector", "unique", false, "IndexWithNameAlreadyExists"),
    ("unique", "range", false, "ConstraintWithNameAlreadyExists"),
    ("unique", "range", true, "ConstraintAlreadyExists"),
    ("unique", "text", false, "ConstraintWithNameAlreadyExists"),
    ("unique", "point", false, "ConstraintWithNameAlreadyExists"),
    (
        "unique",
        "fulltext",
        false,
        "ConstraintWithNameAlreadyExists",
    ),
    ("unique", "vector", false, "ConstraintWithNameAlreadyExists"),
    ("unique", "lookup", false, "ConstraintWithNameAlreadyExists"),
    (
        "unique",
        "unique",
        false,
        "EquivalentSchemaRuleAlreadyExists",
    ),
    ("unique", "unique", true, "ConstraintAlreadyExists"),
];

/// The GQLSTATUS the reference gives each class (ADR-0878's table).
fn gql_status(class: &str) -> &'static str {
    match class {
        "EquivalentSchemaRuleAlreadyExists" | "IndexAlreadyExists" => "22N70",
        "IndexWithNameAlreadyExists" => "22N71",
        "ConstraintAlreadyExists" => "22N65",
        "ConstraintWithNameAlreadyExists" => "22N67",
        other => panic!("class {other} has no recorded status"),
    }
}

#[test]
fn a_blocked_create_reports_the_reference_class_in_every_measured_cell() {
    for &(existing, create, other_name, class) in CELLS {
        let mut conn = connection();
        conn.query(&statement(existing, "x")).unwrap();
        let blocked = statement(create, if other_name { "y" } else { "x" });
        let failure = conn
            .query(&blocked)
            .expect_err(&format!("{existing} then {blocked} must be refused"));
        let error = failure.to_string();
        assert!(
            error.starts_with(&format!("semantic error: {class}")),
            "{existing} then {blocked}: expected {class}, got {error}"
        );
        assert_eq!(
            relate::error_info(&failure).gql_status,
            gql_status(class),
            "{existing} then {blocked}"
        );
    }
}

/// ADR-0878: a `SEARCH` over an index of the wrong kind raises the typed
/// error — the index's kind, the expected kind and the owning constraint are
/// fields, and the rendering is the historical `WrongIndexType: <name>`.
#[test]
fn a_search_over_the_wrong_index_kind_carries_typed_facts() {
    let mut conn = connection();
    conn.query("CREATE CONSTRAINT sig FOR (s:Signal) REQUIRE s.name IS UNIQUE")
        .unwrap();
    let error = conn
        .query("CALL db.index.fulltext.queryNodes('sig', 'x') YIELD node RETURN node")
        .expect_err("a RANGE index cannot serve a full-text query");
    match error.unlocated() {
        relate::Error::WrongIndexType {
            index,
            existing_kind,
            expected_kind,
            owned_by_constraint,
        } => {
            assert_eq!(index, "sig");
            assert_eq!(*existing_kind, "RANGE");
            assert_eq!(*expected_kind, "FULLTEXT");
            assert!(*owned_by_constraint);
        }
        other => panic!("expected the typed wrong-index-type error, got {other:?}"),
    }
    assert_eq!(error.to_string(), "WrongIndexType: sig");
}
