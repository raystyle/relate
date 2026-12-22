use std::collections::BTreeMap;
use std::sync::Arc;

use relate::{
    Database, NotificationCategory, NotificationKind, NotificationSeverity, OpenOptions,
    PreviewFeature, PreviewFeatures, ToolScope, ToolSearchQuery, Value,
};
use serde_json::{json, Map as JsonMap, Value as JsonValue};

fn open_with_ontology_preview() -> Database {
    Database::open_with(
        ":memory:",
        OpenOptions {
            preview: PreviewFeatures::none().with_feature(PreviewFeature::Ontology),
            ..Default::default()
        },
    )
    .expect("open in-memory database with ontology preview")
}

fn set_ontology(conn: &mut relate::Connection, doc: &str) -> relate::Result<relate::QueryResult> {
    conn.query_with_params(
        "CALL db.ontology.set($doc)",
        BTreeMap::from([("doc".to_owned(), Value::String(Arc::from(doc)))]),
    )
}

#[test]
fn catalog_and_revision_track_set_and_drop_and_bind_params_end_to_end() {
    let db = open_with_ontology_preview();
    assert_eq!(db.ontology_revision(), 0);
    assert!(db.ontology_tool_catalog().unwrap().is_empty());

    let mut conn = db.connect().unwrap();
    conn.query("CREATE (:Person {name: 'Ada', age: 36})")
        .unwrap();

    let doc = r#"{
        "schema": "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json",
        "id": "people",
        "version": "1",
        "nodes": {
            "Person": {
                "label": "Person",
                "aliases": ["Engineer"],
                "extensions": {
                    "tools": {
                        "find_by_name": {
                            "type": "CANONICAL_READ_QUERY",
                            "name": "Find Person",
                            "description": "Find a person by name",
                            "query": "MATCH (p:Person {name: $name}) RETURN p.name AS name, p.age AS age",
                            "parameters": {
                                "name": {"type": "STRING", "description": "Person name"}
                            }
                        }
                    }
                }
            }
        },
        "extensions": {
            "tools": {
                "count_all": {
                    "type": "CANONICAL_READ_QUERY",
                    "name": "Count All",
                    "description": "Count all nodes",
                    "query": "MATCH (n) RETURN count(n) AS c"
                }
            }
        }
    }"#;

    let res = set_ontology(&mut conn, doc).unwrap();
    assert!(
        res.notifications().is_empty(),
        "clean tools should emit no warnings: {:?}",
        res.notifications()
    );
    assert_eq!(db.ontology_revision(), 1);

    let catalog1 = db.ontology_tool_catalog().unwrap();
    let catalog2 = db.ontology_tool_catalog().unwrap();
    assert!(Arc::ptr_eq(&catalog1, &catalog2));
    assert_eq!(catalog1.len(), 2);

    let hits = catalog1.search(&ToolSearchQuery {
        query: "engineer",
        ..Default::default()
    });
    assert_eq!(hits.len(), 1);
    let tool = hits[0];
    assert_eq!(tool.name, "Person__find_by_name");
    assert_eq!(tool.scope, ToolScope::Node("Person".to_owned()));

    let args: JsonMap<String, JsonValue> = serde_json::from_value(json!({"name": "Ada"})).unwrap();
    let bound = tool.validate_and_bind_args(&args).unwrap();
    let query_res = conn.query_with_params(&tool.query, bound).unwrap();
    assert_eq!(
        query_res.rows,
        vec![vec![Value::String(Arc::from("Ada")), Value::Int(36)]]
    );

    conn.query("CALL db.ontology.drop()").unwrap();
    assert_eq!(db.ontology_revision(), 2);
    assert!(db.ontology_tool_catalog().unwrap().is_empty());
}

#[test]
fn rejects_reserved_builtin_mcp_tool_names_before_commit() {
    let db = open_with_ontology_preview();
    let mut conn = db.connect().unwrap();

    for reserved in relate::RESERVED_PRODUCT_MCP_TOOL_NAMES {
        let doc = format!(
            r#"{{
                "schema": "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json",
                "id": "bad",
                "version": "1",
                "extensions": {{
                    "tools": {{
                        "{reserved}": {{
                            "type": "CANONICAL_READ_QUERY",
                            "name": "Bad",
                            "description": "Collides",
                            "query": "RETURN 1"
                        }}
                    }}
                }}
            }}"#
        );
        let err = set_ontology(&mut conn, &doc).unwrap_err();
        assert!(
            err.to_string().contains(reserved)
                && err.to_string().contains("reserved built-in MCP tool name"),
            "{reserved}: {err}"
        );
        assert_eq!(db.ontology_revision(), 0);
        assert!(db.ontology_document().unwrap().is_none());

        let direct_err = db.commit_ontology_set(doc).unwrap_err();
        assert!(direct_err.to_string().contains(reserved), "{direct_err}");
        assert_eq!(db.ontology_revision(), 0);
    }
}

#[test]
fn set_emits_all_tool_lint_warnings_without_rejecting_valid_document() {
    let db = open_with_ontology_preview();
    let mut conn = db.connect().unwrap();

    let long_node = "N".repeat(55);
    let doc = format!(
        r#"{{
            "schema": "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json",
            "id": "lints",
            "version": "1",
            "nodes": {{
                "Shared": {{
                    "label": "Shared",
                    "extensions": {{
                        "tools": {{
                            "dup": {{
                                "type": "CANONICAL_READ_QUERY",
                                "name": "Node dup",
                                "description": "Kept",
                                "query": "RETURN 1"
                            }}
                        }}
                    }}
                }},
                "{long_node}": {{
                    "label": "LongNode",
                    "extensions": {{
                        "tools": {{
                            "very_long_tool_name": {{
                                "type": "CANONICAL_READ_QUERY",
                                "name": "Truncated",
                                "description": "Exceeds 64 chars",
                                "query": "RETURN 1"
                            }}
                        }}
                    }}
                }},
                "Bad.Entity!": {{
                    "label": "BadEntity",
                    "extensions": {{
                        "tools": {{
                            "lookup": {{
                                "type": "CANONICAL_READ_QUERY",
                                "name": "Sanitized",
                                "description": "Entity has dots and bangs",
                                "query": "RETURN 1"
                            }}
                        }}
                    }}
                }}
            }},
            "relationships": {{
                "Shared": {{
                    "type": "SHARED",
                    "from": {{"node": "Shared"}},
                    "to": {{"node": "Shared"}},
                    "extensions": {{
                        "tools": {{
                            "dup": {{
                                "type": "CANONICAL_READ_QUERY",
                                "name": "Rel dup",
                                "description": "Skipped",
                                "query": "RETURN 2"
                            }}
                        }}
                    }}
                }}
            }},
            "extensions": {{
                "tools": {{
                    "bad_syntax": {{
                        "type": "CANONICAL_READ_QUERY",
                        "name": "Bad syntax",
                        "description": "Invalid Cypher",
                        "query": "MATCH (n RETURN n"
                    }},
                    "mutating_read": {{
                        "type": "CANONICAL_READ_QUERY",
                        "name": "Mutating read",
                        "description": "Writes in read tool",
                        "query": "CREATE (:Tmp)"
                    }},
                    "ddl_read": {{
                        "type": "CANONICAL_READ_QUERY",
                        "name": "DDL read",
                        "description": "Schema in read tool",
                        "query": "CREATE INDEX tmp_idx FOR (n:Tmp) ON (n.id)"
                    }},
                    "param_mismatch": {{
                        "type": "CANONICAL_READ_QUERY",
                        "name": "Param mismatch",
                        "description": "Undeclared and unused params",
                        "query": "RETURN $undeclared AS v",
                        "parameters": {{
                            "unused": {{"type": "STRING"}}
                        }}
                    }}
                }}
            }}
        }}"#
    );

    let res = set_ontology(&mut conn, &doc).unwrap();
    let notes = res.notifications();
    assert!(
        notes
            .iter()
            .all(|n| n.severity() == NotificationSeverity::Warning
                && n.category() == NotificationCategory::Schema),
        "all ontology tool lints must be WARNING/SCHEMA: {notes:?}"
    );

    let count_kind = |kind: NotificationKind| notes.iter().filter(|n| n.kind() == kind).count();
    assert_eq!(count_kind(NotificationKind::OntologyToolInvalidQuery), 1);
    assert_eq!(
        count_kind(NotificationKind::OntologyToolReadQueryMutates),
        2
    );
    assert_eq!(
        count_kind(NotificationKind::OntologyToolParameterMismatch),
        2
    );
    assert_eq!(count_kind(NotificationKind::OntologyToolNameCollision), 1);
    assert_eq!(count_kind(NotificationKind::OntologyToolNameSanitized), 2);

    assert!(notes.iter().any(
        |n| n.kind() == NotificationKind::OntologyToolParameterMismatch
            && n.description().contains("$undeclared")
    ));
    assert!(notes.iter().any(
        |n| n.kind() == NotificationKind::OntologyToolParameterMismatch
            && n.description().contains("'unused'")
    ));

    let catalog = db.ontology_tool_catalog().unwrap();
    assert_eq!(catalog.get("Shared__dup").unwrap().title, "Node dup");
    assert!(catalog.get("Bad_Entity___lookup").is_some());

    let profiled = conn
        .query_with_params(
            "PROFILE CALL db.ontology.set($doc)",
            BTreeMap::from([("doc".to_owned(), Value::String(Arc::from(doc)))]),
        )
        .unwrap();
    assert!(profiled
        .notifications()
        .iter()
        .any(|n| n.kind() == NotificationKind::OntologyToolInvalidQuery));
}

#[test]
fn ontology_tool_lint_flags_write_routed_read_queries() {
    let db = open_with_ontology_preview();
    let mut conn = db.connect().unwrap();

    let doc = r#"{
        "schema": "https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json",
        "id": "items",
        "version": "1",
        "nodes": {
            "Item": {
                "label": "Item",
                "extensions": {
                    "tools": {
                        "plain_read": {
                            "type": "CANONICAL_READ_QUERY",
                            "name": "Plain read",
                            "description": "Pure read",
                            "query": "MATCH (n:Item) RETURN n"
                        },
                        "dead_write_read": {
                            "type": "CANONICAL_READ_QUERY",
                            "name": "Dead write",
                            "description": "Constant-false write in read tool",
                            "query": "MATCH (n) WHERE false CREATE (:Zed)"
                        },
                        "load_csv_read": {
                            "type": "CANONICAL_READ_QUERY",
                            "name": "Load CSV",
                            "description": "LOAD CSV in read tool",
                            "query": "LOAD CSV FROM 'file:///x.csv' AS r RETURN r"
                        }
                    }
                }
            }
        }
    }"#;

    let res = set_ontology(&mut conn, doc).unwrap();
    let mutating: Vec<&str> = res
        .notifications()
        .iter()
        .filter(|n| n.kind() == NotificationKind::OntologyToolReadQueryMutates)
        .map(|n| n.description())
        .collect();
    assert_eq!(
        mutating.len(),
        2,
        "notifications: {:?}",
        res.notifications()
    );
    assert!(
        mutating.iter().any(|d| d.contains("Item__dead_write_read")),
        "{mutating:?}"
    );
    assert!(
        mutating.iter().any(|d| d.contains("Item__load_csv_read")),
        "{mutating:?}"
    );
    assert!(
        !mutating.iter().any(|d| d.contains("Item__plain_read")),
        "{mutating:?}"
    );
}
