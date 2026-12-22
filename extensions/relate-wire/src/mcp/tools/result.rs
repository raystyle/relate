//! Typed `tools/call` envelopes (host writer + child decoder) and extension
//! writing result payloads serialized by the host (ADR-0442 §2).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The `write_cypher` result payload emitted by the extension host (ADR-0442
/// §2): the statement's mutation counters and the host-owned store's remaining
/// byte budget after the write, typed so the camelCase capacity field spelling
/// (`storeRemainingBytes`) stays pinned to what the handshake published.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteCypherResult {
    /// The mutation counters, in the shared wire vocabulary
    /// (`nodes_created`, …).
    pub counts: Value,
    /// The store's remaining bytes after the write; subtract two of them
    /// to learn what one call cost (see [`Capacity`](super::super::protocol::Capacity)).
    pub store_remaining_bytes: u64,
}

/// The `batch_cypher` result payload emitted by the extension host (ADR-0442
/// §2): one counter object per statement in call order, plus the store's
/// remaining byte budget after the call.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchCypherResult {
    /// The statements' counters, in call order.
    pub results: Vec<Value>,
    /// The store's remaining bytes after the call.
    pub store_remaining_bytes: u64,
}

/// The `tools/call` result: MCP's content envelope around the tool's JSON
/// text. One type for both sides — the host serializes it through
/// [`tool_result`], the child decodes it — so the shape cannot drift.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallResult {
    /// The result's content items.
    pub content: Vec<ToolContent>,
    /// Whether the tool reported a failure.
    #[serde(rename = "isError", default)]
    pub is_error: bool,
}

/// One content item of a `tools/call` result: the tagged `type` decides the
/// variant, so an unknown kind refuses at decode and neither side compares
/// a runtime string.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ToolContent {
    /// A text item — the only kind the mount writes.
    Text {
        /// The item's text.
        text: String,
    },
}

/// Build the canonical MCP `tools/call` result envelope around `text` with
/// `isError: is_error` — the one constructor both the extension mount and the
/// product MCP server serialize through.
pub fn tool_result(text: &str, is_error: bool) -> Value {
    serde_json::to_value(ToolCallResult {
        content: vec![ToolContent::Text {
            text: text.to_string(),
        }],
        is_error,
    })
    .expect("a tools/call result serializes")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The two writing result payloads serialize the capacity member the
    /// handshake's own way (`storeRemainingBytes`).
    #[test]
    fn the_writing_results_carry_the_remaining_bytes_camel_cased() {
        let write = WriteCypherResult {
            counts: json!({"nodes_created": 2}),
            store_remaining_bytes: 4096,
        };
        assert_eq!(
            serde_json::to_value(&write).unwrap(),
            json!({"counts": {"nodes_created": 2}, "storeRemainingBytes": 4096})
        );

        let batch = BatchCypherResult {
            results: vec![json!({"nodes_created": 1})],
            store_remaining_bytes: 2048,
        };
        assert_eq!(
            serde_json::to_value(&batch).unwrap(),
            json!({"results": [{"nodes_created": 1}], "storeRemainingBytes": 2048})
        );
    }

    /// The writer and the reader share one schema: what `tool_result`
    /// writes — both success and failure — the tagged decode accepts.
    #[test]
    fn the_tool_result_round_trips_through_the_typed_decode() {
        let written = tool_result("{\"counts\":{}}", false);
        let decoded: ToolCallResult = serde_json::from_value(written).unwrap();
        assert_eq!(
            decoded,
            ToolCallResult {
                content: vec![ToolContent::Text {
                    text: "{\"counts\":{}}".to_string()
                }],
                is_error: false,
            }
        );
        let failed = tool_result("unknown tool 'nope'", true);
        let decoded: ToolCallResult = serde_json::from_value(failed).unwrap();
        assert_eq!(
            decoded,
            ToolCallResult {
                content: vec![ToolContent::Text {
                    text: "unknown tool 'nope'".to_string()
                }],
                is_error: true,
            }
        );
        // An unknown content kind refuses at decode — the tagged enum, not
        // a runtime string compare.
        let image = json!({"content": [{"type": "image", "data": "…"}], "isError": false});
        let err = serde_json::from_value::<ToolCallResult>(image).unwrap_err();
        assert!(err.to_string().contains("unknown variant"), "{err}");
    }
}
