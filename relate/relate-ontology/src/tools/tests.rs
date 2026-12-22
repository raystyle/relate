use std::sync::Arc;

use relate_core::Value as CoreValue;
use serde_json::{json, Map as JsonMap, Value as JsonValue};

use crate::{
    is_valid_tool_name_char, parse_ontology_document, CatalogWarning, NameAdjustment,
    OntologyToolCatalog, ToolArgError, ToolScope, ToolScopeKind, ToolSearchQuery, ToolType,
    MAX_TOOL_NAME_LEN,
};

fn doc_with(extra: &str) -> crate::GraphModel {
    let raw = format!(
        r#"{{"schema":"https://neo4j.com/docs/ontology-graph-spec/2.0.0/schema.json","id":"m","version":"1"{extra}}}"#
    );
    parse_ontology_document(raw.as_bytes()).expect("valid 2.0.0 ontology document")
}

#[test]
fn extracts_all_three_scopes_in_deterministic_order() {
    let model = doc_with(
        r#","nodes":{
            "Person":{
                "label":"Person",
                "aliases":["Actor","Human"],
                "extensions":{"tools":{
                    "find_by_name":{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"Find Person",
                        "description":"Find people by name",
                        "query":"MATCH (p:Person {name: $name}) RETURN p",
                        "parameters":{"name":{"type":"STRING","description":"Person name"}}
                    }
                }}
            }
        },
        "relationships":{
            "ACTED_IN":{
                "type":"ACTED_IN",
                "from":{"node":"Person"},
                "to":{"node":"Person"},
                "aliases":["StarredIn"],
                "extensions":{"tools":{
                    "add_role":{
                        "type":"CANONICAL_WRITE_QUERY",
                        "name":"Add Role",
                        "description":"Create an acting credit",
                        "query":"MATCH (a:Person {name: $a}), (b:Person {name: $b}) CREATE (a)-[:ACTED_IN]->(b)",
                        "parameters":{"a":{"type":"STRING"},"b":{"type":"STRING"}}
                    }
                }}
            }
        },
        "extensions":{"tools":{
            "top_entities":{
                "type":"CANONICAL_READ_QUERY",
                "name":"Top Entities",
                "description":"List top nodes",
                "query":"MATCH (n) RETURN n LIMIT $limit",
                "parameters":{"limit":{"type":"INTEGER"}}
            }
        }}"#,
    );

    let catalog = OntologyToolCatalog::from_model(&model);
    assert!(catalog.warnings().is_empty());
    assert!(catalog.reserved_collisions().is_empty());

    let tools: Vec<_> = catalog.tools().collect();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["top_entities", "Person__find_by_name", "ACTED_IN__add_role"]
    );
    assert_eq!(tools[0].scope, ToolScope::Model);
    assert_eq!(tools[1].scope, ToolScope::Node("Person".to_owned()));
    assert_eq!(tools[1].entity_aliases, vec!["Actor", "Human"]);
    assert_eq!(
        tools[2].scope,
        ToolScope::Relationship("ACTED_IN".to_owned())
    );
    assert_eq!(tools[2].entity_aliases, vec!["StarredIn"]);
    assert!(catalog.get("Person__find_by_name").unwrap().is_read_only());
    assert!(!catalog.get("ACTED_IN__add_role").unwrap().is_read_only());
}

#[test]
fn sanitizes_invalid_chars_and_truncates_to_64_chars() {
    let long_id = "a".repeat(50);
    let long_tool = "b".repeat(30);
    let model = doc_with(&format!(
        r#","nodes":{{
            "User Profile/1":{{
                "label":"User",
                "extensions":{{"tools":{{
                    "find_by_email":{{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"Find",
                        "description":"Find user",
                        "query":"MATCH (u:User) RETURN u"
                    }}
                }}}}
            }},
            "{long_id}":{{
                "label":"Long",
                "extensions":{{"tools":{{
                    "{long_tool}":{{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"Long tool",
                        "description":"Long",
                        "query":"RETURN 1"
                    }}
                }}}}
            }}
        }}"#
    ));

    let catalog = OntologyToolCatalog::from_model(&model);
    let tools: Vec<_> = catalog.tools().collect();
    assert_eq!(catalog.len(), 2);
    assert_eq!(tools[0].name, "User_Profile_1__find_by_email");
    assert_eq!(tools[1].name.len(), MAX_TOOL_NAME_LEN);
    assert!(tools
        .iter()
        .all(|t| t.name.len() <= MAX_TOOL_NAME_LEN && t.name.chars().all(is_valid_tool_name_char)));

    assert_eq!(catalog.warnings().len(), 2);
    assert!(matches!(
        &catalog.warnings()[0],
        CatalogWarning::NameSanitized {
            adjustment: NameAdjustment::Sanitized,
            ..
        }
    ));
    assert!(matches!(
        &catalog.warnings()[1],
        CatalogWarning::NameSanitized {
            adjustment: NameAdjustment::Truncated,
            ..
        }
    ));
}

#[test]
fn warns_and_skips_second_on_cross_scope_and_sanitized_collisions() {
    let model = doc_with(
        r#","nodes":{
            "Shared":{
                "label":"Shared",
                "extensions":{"tools":{
                    "lookup":{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"Node lookup",
                        "description":"From node",
                        "query":"RETURN 'node'"
                    }
                }}
            },
            "a.b":{
                "label":"AB1",
                "extensions":{"tools":{
                    "find":{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"First sanitized",
                        "description":"First",
                        "query":"RETURN 1"
                    }
                }}
            },
            "a b":{
                "label":"AB2",
                "extensions":{"tools":{
                    "find":{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"Second sanitized",
                        "description":"Second",
                        "query":"RETURN 2"
                    }
                }}
            }
        },
        "relationships":{
            "Shared":{
                "type":"SHARED",
                "from":{"node":"Shared"},
                "to":{"node":"Shared"},
                "extensions":{"tools":{
                    "lookup":{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"Rel lookup",
                        "description":"From rel",
                        "query":"RETURN 'rel'"
                    }
                }}
            }
        }"#,
    );

    let catalog = OntologyToolCatalog::from_model(&model);
    let names: Vec<&str> = catalog.tools().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["Shared__lookup", "a_b__find"]);
    assert_eq!(catalog.get("a_b__find").unwrap().title, "First sanitized");
    assert_eq!(catalog.get("Shared__lookup").unwrap().title, "Node lookup");

    let collisions: Vec<&CatalogWarning> = catalog
        .warnings()
        .iter()
        .filter(|w| matches!(w, CatalogWarning::NameCollision { .. }))
        .collect();
    assert_eq!(collisions.len(), 2);
}

#[test]
fn detects_and_excludes_reserved_builtin_mcp_names() {
    let model = doc_with(
        r#","extensions":{"tools":{
            "get_ontology":{
                "type":"CANONICAL_READ_QUERY",
                "name":"Shadow ontology",
                "description":"Bad",
                "query":"RETURN 1"
            },
            "search_tools":{
                "type":"CANONICAL_READ_QUERY",
                "name":"Shadow search",
                "description":"Bad",
                "query":"RETURN 2"
            },
            "valid_tool":{
                "type":"CANONICAL_READ_QUERY",
                "name":"Valid",
                "description":"Ok",
                "query":"RETURN 3"
            }
        }}"#,
    );

    let catalog = OntologyToolCatalog::from_model(&model);
    assert_eq!(catalog.len(), 1);
    assert!(catalog.get("valid_tool").is_some());
    assert!(catalog.get("get_ontology").is_none());
    let err = catalog.check_reserved_names().unwrap_err();
    assert_eq!(err.collisions.len(), 2);
    assert_eq!(err.collisions[0].resolved_name, "get_ontology");
    assert_eq!(err.collisions[1].resolved_name, "search_tools");
}

#[test]
fn builds_json_schema_and_validates_all_eight_parameter_types() {
    let model = doc_with(
        r#","extensions":{"tools":{
            "all_types":{
                "type":"CANONICAL_READ_QUERY",
                "name":"All types",
                "description":"Exercises all 8 parameter types",
                "query":"RETURN $s, $i, $f, $b, $ls, $li, $lf, $lb",
                "parameters":{
                    "s":{"type":"STRING","description":"a string"},
                    "i":{"type":"INTEGER"},
                    "f":{"type":"FLOAT"},
                    "b":{"type":"BOOLEAN"},
                    "ls":{"type":"LIST<STRING>"},
                    "li":{"type":"LIST<INTEGER>"},
                    "lf":{"type":"LIST<FLOAT>"},
                    "lb":{"type":"LIST<BOOLEAN>"}
                }
            }
        }}"#,
    );

    let catalog = OntologyToolCatalog::from_model(&model);
    let tool = catalog.get("all_types").unwrap();
    let schema = tool.input_schema().unwrap();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(
        schema["required"],
        json!(["s", "i", "f", "b", "ls", "li", "lf", "lb"])
    );
    assert_eq!(
        schema["properties"]["s"],
        json!({"type": "string", "description": "a string"})
    );
    assert_eq!(schema["properties"]["i"], json!({"type": "integer"}));
    assert_eq!(schema["properties"]["f"], json!({"type": "number"}));
    assert_eq!(schema["properties"]["b"], json!({"type": "boolean"}));
    assert_eq!(
        schema["properties"]["ls"],
        json!({"type": "array", "items": {"type": "string"}})
    );
    assert_eq!(
        schema["properties"]["li"],
        json!({"type": "array", "items": {"type": "integer"}})
    );
    assert_eq!(
        schema["properties"]["lf"],
        json!({"type": "array", "items": {"type": "number"}})
    );
    assert_eq!(
        schema["properties"]["lb"],
        json!({"type": "array", "items": {"type": "boolean"}})
    );

    let good: JsonMap<String, JsonValue> = serde_json::from_value(json!({
        "s": "hello",
        "i": 42,
        "f": 3.5,
        "b": true,
        "ls": ["a", "b"],
        "li": [1, -2],
        "lf": [1, 2.5],
        "lb": [true, false]
    }))
    .unwrap();
    let bound = tool.validate_and_bind_args(&good).unwrap();
    assert_eq!(bound["s"], CoreValue::String(Arc::from("hello")));
    assert_eq!(bound["i"], CoreValue::Int(42));
    assert_eq!(bound["f"], CoreValue::Float(3.5));
    assert_eq!(bound["b"], CoreValue::Bool(true));
    assert_eq!(
        bound["ls"],
        CoreValue::List(Arc::new(vec![
            CoreValue::String(Arc::from("a")),
            CoreValue::String(Arc::from("b")),
        ]))
    );
    assert_eq!(
        bound["li"],
        CoreValue::List(Arc::new(vec![CoreValue::Int(1), CoreValue::Int(-2)]))
    );
    assert_eq!(
        bound["lf"],
        CoreValue::List(Arc::new(vec![CoreValue::Float(1.0), CoreValue::Float(2.5)]))
    );
    assert_eq!(
        bound["lb"],
        CoreValue::List(Arc::new(vec![
            CoreValue::Bool(true),
            CoreValue::Bool(false)
        ]))
    );

    let mut missing = good.clone();
    missing.remove("b");
    assert_eq!(
        tool.validate_and_bind_args(&missing),
        Err(ToolArgError::MissingParameter {
            tool: "all_types".to_owned(),
            parameter: "b".to_owned(),
        })
    );

    let mut extra = good.clone();
    extra.insert("extra".to_owned(), json!(1));
    assert_eq!(
        tool.validate_and_bind_args(&extra),
        Err(ToolArgError::UnknownParameter {
            tool: "all_types".to_owned(),
            parameter: "extra".to_owned(),
        })
    );

    let mut float_for_int = good.clone();
    float_for_int.insert("i".to_owned(), json!(1.5));
    assert!(matches!(
        tool.validate_and_bind_args(&float_for_int),
        Err(ToolArgError::TypeMismatch { parameter, expected: "INTEGER", .. }) if parameter == "i"
    ));

    let mut bad_list = good.clone();
    bad_list.insert("li".to_owned(), json!([1, "two"]));
    assert!(matches!(
        tool.validate_and_bind_args(&bad_list),
        Err(ToolArgError::TypeMismatch { parameter, expected: "LIST<INTEGER>", .. }) if parameter == "li"
    ));
}

#[test]
fn searches_across_name_title_description_scope_aliases_and_params() {
    let model = doc_with(
        r#","nodes":{
            "Person":{
                "label":"Person",
                "aliases":["CastMember"],
                "extensions":{"tools":{
                    "by_email":{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"Lookup Contact",
                        "description":"Find person record",
                        "query":"MATCH (p:Person {email: $email}) RETURN p",
                        "parameters":{"email":{"type":"STRING"}}
                    },
                    "update_bio":{
                        "type":"CANONICAL_WRITE_QUERY",
                        "name":"Update Bio",
                        "description":"Edit biography text",
                        "query":"MATCH (p:Person) SET p.bio = $bio",
                        "parameters":{"bio":{"type":"STRING"}}
                    }
                }}
            }
        },
        "extensions":{"tools":{
            "graph_summary":{
                "type":"CANONICAL_READ_QUERY",
                "name":"Graph Summary",
                "description":"Overview counts",
                "query":"MATCH (n) RETURN count(n)"
            }
        }}"#,
    );

    let catalog = OntologyToolCatalog::from_model(&model);

    let by_alias = catalog.search(&ToolSearchQuery {
        query: "castmember",
        ..Default::default()
    });
    assert_eq!(by_alias.len(), 2);

    let by_param = catalog.search(&ToolSearchQuery {
        query: "email",
        ..Default::default()
    });
    assert_eq!(by_param.len(), 1);
    assert_eq!(by_param[0].name, "Person__by_email");

    let read_only = catalog.search(&ToolSearchQuery {
        tool_type: Some(ToolType::CanonicalReadQuery),
        ..Default::default()
    });
    assert_eq!(read_only.len(), 2);
    assert!(read_only.iter().all(|t| t.is_read_only()));

    let writes_only = catalog.search(&ToolSearchQuery {
        scope: Some(ToolScopeKind::Node),
        tool_type: Some(ToolType::CanonicalWriteQuery),
        ..Default::default()
    });
    assert_eq!(writes_only.len(), 1);
    assert_eq!(writes_only[0].name, "Person__update_bio");

    let limited = catalog.search(&ToolSearchQuery {
        limit: Some(1),
        ..Default::default()
    });
    assert_eq!(limited.len(), 1);
}

#[test]
fn wire_tool_types_match_the_vendored_schema() {
    let schema_types = crate::fixtures::schema_enum("ToolType");
    let schema_refs: Vec<&str> = schema_types.iter().map(String::as_str).collect();
    assert_eq!(schema_refs, relate_model::mcp_tools::ONTOLOGY_TOOL_TYPES);
}

#[test]
fn parse_tool_type_accepts_all_wire_names_and_rejects_unknown() {
    for raw in relate_model::mcp_tools::ONTOLOGY_TOOL_TYPES {
        let parsed = super::parse_tool_type(raw).unwrap();
        assert_eq!(parsed.as_str(), *raw);
    }

    let err = super::parse_tool_type("BOGUS").unwrap_err();
    assert_eq!(err.raw, "BOGUS");
    let msg = err.to_string();
    for raw in relate_model::mcp_tools::ONTOLOGY_TOOL_TYPES {
        assert!(msg.contains(raw), "{msg}");
    }
}

#[test]
fn wire_tool_scopes_match_tool_scope_kind() {
    assert_eq!(
        ToolScopeKind::ALL
            .iter()
            .map(|k| k.as_str())
            .collect::<Vec<_>>(),
        relate_model::mcp_tools::ONTOLOGY_TOOL_SCOPES
    );
}

#[test]
fn wire_document_formats_match_document_format() {
    assert_eq!(
        crate::DocumentFormat::Yaml.as_str(),
        relate_model::mcp_tools::DEFAULT_ONTOLOGY_DOCUMENT_FORMAT
    );
    let mut format_names: Vec<&str> = crate::DocumentFormat::ALL
        .iter()
        .map(|f| f.as_str())
        .collect();
    let mut wire_formats: Vec<&str> = relate_model::mcp_tools::ONTOLOGY_DOCUMENT_FORMATS.to_vec();
    format_names.sort_unstable();
    wire_formats.sort_unstable();
    assert_eq!(format_names, wire_formats);
}

#[test]
fn search_matching_applies_limit_after_predicate() {
    let model = doc_with(
        r#","nodes":{
            "Person":{
                "label":"Person",
                "extensions":{"tools":{
                    "a_write":{
                        "type":"CANONICAL_WRITE_QUERY",
                        "name":"A write",
                        "description":"A write",
                        "query":"CREATE (:Person)"
                    },
                    "b_read":{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"B read",
                        "description":"B read",
                        "query":"MATCH (p:Person) RETURN p"
                    },
                    "c_read":{
                        "type":"CANONICAL_READ_QUERY",
                        "name":"C read",
                        "description":"C read",
                        "query":"MATCH (p:Person) RETURN count(p)"
                    }
                }}
            }
        }"#,
    );
    let catalog = OntologyToolCatalog::from_model(&model);
    let hits = catalog.search_matching(
        &ToolSearchQuery {
            limit: Some(1),
            ..Default::default()
        },
        crate::ResolvedTool::is_read_only,
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "Person__b_read");
}
