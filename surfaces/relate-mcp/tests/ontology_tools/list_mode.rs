//! `--tools list` projection, annotations, strict parameter binding, read-gate
//! enforcement, and `--read-only` filtering.

use relate_mcp::{McpServer, OntologyToolsMode};
use serde_json::json;

use super::{call_json, call_text, listed_names, rpc, seeded_read_only_server, seeded_server};

fn seeded_list_server() -> McpServer {
    seeded_server("g", None)
}

#[test]
fn list_mode_projects_prefixed_tools_in_deterministic_order() {
    let server = seeded_list_server();
    assert_eq!(
        listed_names(&server),
        vec![
            "g-write_cypher",
            "g-read_cypher",
            "g-get_schema",
            "g-get_ontology",
            "g-count_people",
            "g-sneaky_write",
            "g-Person__find_by_name",
            "g-Person__add_person",
            "g-KNOWS__neighbors",
        ]
    );
}

#[test]
fn list_mode_populates_annotations_descriptions_and_closed_schemas() {
    let server = seeded_list_server();
    let list = rpc(&server, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();

    let find_spec = tools
        .iter()
        .find(|t| t["name"] == "g-Person__find_by_name")
        .unwrap();
    assert!(find_spec["description"]
        .as_str()
        .unwrap()
        .starts_with("[Node: Person] "));
    assert_eq!(find_spec["annotations"]["title"], "Find Person");
    assert_eq!(find_spec["annotations"]["readOnlyHint"], true);
    assert_eq!(find_spec["annotations"]["destructiveHint"], false);
    assert_eq!(find_spec["inputSchema"]["additionalProperties"], false);

    let add_spec = tools
        .iter()
        .find(|t| t["name"] == "g-Person__add_person")
        .unwrap();
    assert_eq!(add_spec["annotations"]["readOnlyHint"], false);
    assert_eq!(add_spec["annotations"]["destructiveHint"], true);
}

#[test]
fn list_mode_executes_valid_call_and_rejects_extra_parameters() {
    let server = seeded_list_server();
    let env = call_json(&server, "g-Person__find_by_name", json!({"name": "Ada"}));
    assert_eq!(env["rows"], json!([{"name": "Ada"}]));
    assert!(env["plan"].is_object());
    assert!(env["notifications"].is_array());

    let extra_err = call_text(
        &server,
        "g-Person__find_by_name",
        json!({"name": "Ada", "extra": 1}),
    )
    .unwrap_err();
    assert!(extra_err.contains("unknown parameter"), "{extra_err}");
}

#[test]
fn list_mode_enforces_read_gate_on_misdeclared_read_tool() {
    let server = seeded_list_server();
    assert_eq!(
        call_text(&server, "g-sneaky_write", json!({})).unwrap_err(),
        relate_mcp::tools::READ_ONLY_REJECTION
    );
}

#[test]
fn list_mode_read_only_server_hides_and_refuses_write_tools() {
    let ro_server = seeded_read_only_server(OntologyToolsMode::List);
    let ro_names = listed_names(&ro_server);
    assert!(ro_names.contains(&"Person__find_by_name".to_owned()));
    assert!(!ro_names.contains(&"Person__add_person".to_owned()));
    assert!(call_text(&ro_server, "Person__add_person", json!({"name": "Bob"})).is_err());
}
