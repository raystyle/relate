//! Stdio `capabilities.tools.listChanged` advertisement and
//! `notifications/tools/list_changed` emission on committed ontology changes.

use relate_mcp::{serve_stdio, OntologyToolsMode};
use serde_json::{json, Value as Json};

use super::{previews_server, rpc, SAMPLE_ONTOLOGY};

#[test]
fn stdio_list_mode_advertises_list_changed_and_emits_notification_on_set_and_drop() {
    let server = previews_server("", Some(OntologyToolsMode::List));
    let init = rpc(&server, "initialize", json!({}));
    assert_eq!(
        init["result"]["capabilities"]["tools"]["listChanged"],
        json!(true)
    );

    let set_call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "write_cypher",
            "arguments": {
                "statement": "CALL db.ontology.set($doc)",
                "parameters": {"doc": SAMPLE_ONTOLOGY}
            }
        }
    });
    let drop_call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "write_cypher",
            "arguments": {
                "statement": "CALL db.ontology.drop()"
            }
        }
    });
    let input = format!("{set_call}\n{drop_call}\n");
    let mut output = Vec::new();
    serve_stdio(&server, input.as_bytes(), &mut output).unwrap();
    let lines: Vec<Json> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[1]["method"], "notifications/tools/list_changed");
    assert_eq!(lines[2]["id"], 2);
    assert_eq!(lines[3]["method"], "notifications/tools/list_changed");
}
