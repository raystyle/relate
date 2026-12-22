//! The JavaScript `options` object a page passes to `new RelateDb(...)` /
//! `RelateDb.open(...)`: the typed stand-in for the environment variables
//! the engine reads at open (a wasm host has no process environment).
//! Compiles on every target so the grammar is unit-tested natively; the
//! wasm32 bindings hand it the object's JSON text.

use relate::{OpenMode, OpenOptions, PreviewFeatures};

/// The accepted keys. Unknown keys are refused (`deny_unknown_fields`) so a
/// misspelt limit never silently leaves the default in force. Every field
/// maps 1:1 onto an [`OpenOptions`] field and keeps its semantics, ranges
/// and validation (which the engine applies at open).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct JsOpenOptions {
    /// `RELATE_MAX_TRAVERSAL_DEPTH` (ADR-0466, ADR-0843): 1 through 10000.
    max_traversal_depth: Option<u32>,
    /// `RELATE_EXPRESSION_MEMORY_LIMIT` (ADR-0463), bytes; 0 = no cap.
    expression_memory_limit: Option<u64>,
    /// `RELATE_EXPRESSION_MEMO_BUDGET` (ADR-0657), whole MiB; 0 = off.
    expression_memo_budget: Option<u64>,
    /// `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` (ADR-0042), bytes; 0 = unlimited.
    logical_graph_size_limit: Option<u64>,
    /// `RELATE_CONCURRENT_LOGICAL_WORKSPACE_LIMIT` (ADR-0452), bytes.
    concurrent_logical_workspace_limit: Option<u64>,
    /// Safe mode (ADR-0477).
    safe_mode: Option<bool>,
}

impl JsOpenOptions {
    /// Decode the page's options object from its JSON text. `None` (the
    /// page passed `undefined` or `null`) means no options; absence is
    /// decided once, at the JS boundary.
    pub(crate) fn parse(options: Option<&str>) -> Result<Self, String> {
        match options {
            None => Ok(Self::default()),
            Some(text) => {
                serde_json::from_str(text).map_err(|e| format!("invalid RelateDb options: {e}"))
            }
        }
    }

    /// The handle's open request: the mode and resolved preview opt-in the
    /// constructor arguments carry, plus the knobs this object supplied.
    pub(crate) fn into_options(self, mode: OpenMode, preview: PreviewFeatures) -> OpenOptions {
        OpenOptions {
            max_traversal_depth: self.max_traversal_depth,
            expression_memory_limit: self.expression_memory_limit,
            expression_memo_budget: self.expression_memo_budget,
            logical_graph_size_limit: self.logical_graph_size_limit,
            concurrent_logical_workspace_limit: self.concurrent_logical_workspace_limit,
            safe_mode: self.safe_mode.unwrap_or(false),
            preview,
            ..OpenOptions::with_mode(mode)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn open(options: serde_json::Value) -> OpenOptions {
        JsOpenOptions::parse(Some(&options.to_string()))
            .unwrap()
            .into_options(OpenMode::Writable, PreviewFeatures::none())
    }

    #[test]
    fn absence_means_no_options() {
        let o = JsOpenOptions::parse(None)
            .unwrap()
            .into_options(OpenMode::Writable, PreviewFeatures::none());
        assert_eq!(o.max_traversal_depth, None);
        assert!(!o.safe_mode);
    }

    #[test]
    fn keys_land_on_the_matching_open_option() {
        let o = open(json!({
            "maxTraversalDepth": 1200, "expressionMemoryLimit": 0, "expressionMemoBudget": 4,
            "logicalGraphSizeLimit": 1_048_576, "concurrentLogicalWorkspaceLimit": 2_097_152,
            "safeMode": true,
        }));
        assert_eq!(o.max_traversal_depth, Some(1200));
        assert_eq!(o.expression_memory_limit, Some(0));
        assert_eq!(o.expression_memo_budget, Some(4));
        assert_eq!(o.logical_graph_size_limit, Some(1_048_576));
        assert_eq!(o.concurrent_logical_workspace_limit, Some(2_097_152));
        assert!(o.safe_mode);
    }

    #[test]
    fn the_constructor_mode_and_preview_survive() {
        let preview = PreviewFeatures::parse_named("preview", "ontology").features();
        let o = JsOpenOptions::parse(Some(&json!({"maxTraversalDepth": 9}).to_string()))
            .unwrap()
            .into_options(OpenMode::ReadOnly, preview);
        assert_eq!(o.mode, OpenMode::ReadOnly);
        assert_eq!(o.preview, preview);
        assert_eq!(o.max_traversal_depth, Some(9));
    }

    #[test]
    fn an_unknown_key_or_wrong_type_is_refused() {
        let unknown =
            JsOpenOptions::parse(Some(&json!({"maxTraversalDept": 9}).to_string())).unwrap_err();
        assert!(unknown.contains("maxTraversalDept"), "{unknown}");
        assert!(
            JsOpenOptions::parse(Some(&json!({"maxTraversalDepth": "9"}).to_string())).is_err()
        );
        assert!(JsOpenOptions::parse(Some(&json!({"maxTraversalDepth": -1}).to_string())).is_err());
        assert!(JsOpenOptions::parse(Some(&json!([1]).to_string())).is_err());
    }

    #[test]
    fn the_engine_rejects_an_out_of_range_depth_at_open() {
        let err = relate::Database::open_with(":memory:", open(json!({"maxTraversalDepth": 0})))
            .err()
            .expect("0 is invalid");
        assert!(err.to_string().contains("max_traversal_depth"), "{err}");
    }

    #[test]
    fn a_raised_depth_admits_a_longer_bound_than_the_default() {
        let run = |opts: OpenOptions| {
            let db = relate::Database::open_with(":memory:", opts).unwrap();
            let mut c = db.connect().unwrap();
            c.query("MATCH (a)-[*1..700]->(b) RETURN count(*)")
                .map(|_| ())
        };
        assert!(
            run(OpenOptions::default()).is_err(),
            "default 500 refuses *1..700"
        );
        run(open(json!({"maxTraversalDepth": 800}))).unwrap();
    }

    /// The options object's numeric caps at their documented edges, on the
    /// native host (the wasm run of the same boundaries is
    /// `bindings/tests/caps.rs`): `maxTraversalDepth` is a `u32`, so
    /// `u32::MAX` decodes (the engine then refuses it past 10000) and the
    /// next integer is no value the key takes; the byte and MiB keys are
    /// `u64`.
    #[test]
    fn the_numeric_keys_decode_at_their_type_edges() {
        let u32_max = u64::from(u32::MAX);
        assert_eq!(
            open(json!({"maxTraversalDepth": u32_max})).max_traversal_depth,
            Some(u32::MAX)
        );
        let past =
            JsOpenOptions::parse(Some(&json!({"maxTraversalDepth": u32_max + 1}).to_string()))
                .unwrap_err();
        assert!(past.starts_with("invalid RelateDb options: "), "{past}");
        for key in [
            "expressionMemoryLimit",
            "expressionMemoBudget",
            "logicalGraphSizeLimit",
            "concurrentLogicalWorkspaceLimit",
        ] {
            let parsed = JsOpenOptions::parse(Some(&format!(r#"{{"{key}": {}}}"#, u64::MAX)));
            assert!(parsed.is_ok(), "{key} takes u64::MAX");
            let past = format!(r#"{{"{key}": {}}}"#, u128::from(u64::MAX) + 1);
            assert!(
                JsOpenOptions::parse(Some(&past)).is_err(),
                "{key} refuses u64::MAX + 1"
            );
        }
    }
}
