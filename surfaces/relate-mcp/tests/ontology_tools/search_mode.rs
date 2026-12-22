//! `--tools search` progressive discovery (`search_tools`, `run_read_tool`,
//! `run_write_tool`), query length cap, read/write gate enforcement, and
//! `--read-only` filtering.

use relate_mcp::{McpServer, OntologyToolsMode};
use serde_json::json;

use super::{call_json, call_text, listed_names, seeded_read_only_server, seeded_server};

fn seeded_search_server() -> McpServer {
    seeded_server("s", Some(OntologyToolsMode::Search))
}

#[test]
fn search_mode_lists_meta_tools_and_discovers_by_alias() {
    let server = seeded_search_server();
    assert_eq!(
        listed_names(&server),
        vec![
            "s-write_cypher",
            "s-read_cypher",
            "s-get_schema",
            "s-get_ontology",
            "s-search_tools",
            "s-run_read_tool",
            "s-run_write_tool",
        ]
    );

    let search_json = call_json(
        &server,
        "s-search_tools",
        json!({"query": "castmember", "scope": "node"}),
    );
    let found = search_json["tools"].as_array().unwrap();
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|t| t["inputSchema"].is_object()));
}

#[test]
fn search_mode_run_read_tool_executes_reads_and_refuses_writes() {
    let server = seeded_search_server();
    let env = call_json(
        &server,
        "s-run_read_tool",
        json!({"name": "KNOWS__neighbors", "arguments": {"name": "Ada"}}),
    );
    assert_eq!(env["rows"], json!([{"name": "Grace"}]));

    assert_eq!(
        call_text(
            &server,
            "s-run_read_tool",
            json!({"name": "Person__add_person", "arguments": {"name": "Lin"}}),
        )
        .unwrap_err(),
        relate_mcp::tools::READ_ONLY_REJECTION
    );

    assert_eq!(
        call_text(
            &server,
            "s-run_read_tool",
            json!({"name": "sneaky_write", "arguments": {}}),
        )
        .unwrap_err(),
        relate_mcp::tools::READ_ONLY_REJECTION
    );
}

#[test]
fn search_mode_run_write_tool_executes_writes_and_refuses_reads() {
    let server = seeded_search_server();
    let write_env = call_json(
        &server,
        "s-run_write_tool",
        json!({"name": "Person__add_person", "arguments": {"name": "Lin"}}),
    );
    assert_eq!(write_env["rows"], json!([{"name": "Lin"}]));
    assert_eq!(write_env["stats"]["nodes_created"], 1);

    assert_eq!(
        call_text(
            &server,
            "s-run_write_tool",
            json!({"name": "count_people", "arguments": {}}),
        )
        .unwrap_err(),
        relate_mcp::tools::WRITE_ONLY_REJECTION
    );
}

#[test]
fn search_mode_rejects_oversized_search_query() {
    let server = seeded_search_server();
    let oversized_err = call_text(
        &server,
        "s-search_tools",
        json!({"query": "a".repeat(4097)}),
    )
    .unwrap_err();
    assert!(
        oversized_err.contains("at most 4096 bytes"),
        "{oversized_err}"
    );
}

#[test]
fn search_mode_read_only_server_hides_write_tools_and_filters_search() {
    let ro_server = seeded_read_only_server(OntologyToolsMode::Search);
    let ro_names = listed_names(&ro_server);
    assert!(ro_names.contains(&"search_tools".to_owned()));
    assert!(ro_names.contains(&"run_read_tool".to_owned()));
    assert!(!ro_names.contains(&"run_write_tool".to_owned()));

    let ro_json = call_json(&ro_server, "search_tools", json!({"query": "castmember"}));
    let ro_found = ro_json["tools"].as_array().unwrap();
    assert_eq!(ro_found.len(), 1);
    assert_eq!(ro_found[0]["name"], "Person__find_by_name");

    assert!(call_text(
        &ro_server,
        "run_write_tool",
        json!({"name": "Person__add_person", "arguments": {"name": "Nope"}}),
    )
    .is_err());
}
