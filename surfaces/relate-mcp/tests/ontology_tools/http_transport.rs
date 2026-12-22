//! Streamable-HTTP transport integration for `--tools list`: `listChanged: false`
//! advertisement and POST `tools/list` round-trip.

use relate_mcp::{handle_http, McpServer, McpServerConfig, Transport};
use serde_json::{json, Value as Json};

use super::{open_both_previews_db, rpc, seed_ontology};

#[test]
fn list_mode_http_initialize_disables_list_changed_and_lists_via_post() {
    let db = open_both_previews_db();
    seed_ontology(&db);
    let server = McpServer::new(
        db,
        McpServerConfig {
            transport: Transport::Http {
                host: "127.0.0.1".to_owned(),
                port: 0,
            },
            namespace: "g".to_owned(),
            ontology_tools: None, // defaults to List when ontology-tools preview is on
            ..Default::default()
        },
    )
    .unwrap();
    let init = rpc(&server, "initialize", json!({}));
    assert_eq!(
        init["result"]["capabilities"]["tools"],
        json!({"listChanged": false})
    );

    let list_http = handle_http(
        &server,
        "POST",
        None,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
    );
    assert_eq!(list_http.status, 200);
    let list_json: Json = serde_json::from_str(&list_http.body).unwrap();
    assert!(list_json["result"]["tools"].is_array());
}
