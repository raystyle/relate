//! The nesting rows' statements for the Node test (`input-caps.test.mjs`),
//! rendered from the shared table (`relate_test_support::input_caps`) to JSON
//! at test time, under the cargo target directory: the Node test runs each
//! row on a fresh instance and so cannot call the Rust builders, and keeps no
//! hand-written copy and no committed one. Host-side only.

#![cfg(not(target_arch = "wasm32"))]

use relate_parser::parser::{MAX_NESTING_DEPTH, MAX_QUERY_BYTES};
use relate_test_support::input_caps::{self, Answer};
use serde_json::{json, Value};

/// The one cell a row's statement at `n` returns, as JSON.
fn answer_json(answer: Answer, n: usize) -> Value {
    match answer {
        Answer::Any => Value::Null,
        Answer::True => json!(true),
        Answer::One => json!(1),
        Answer::OneWrappedInLists => (0..n).fold(json!(1), |inner, _| Value::Array(vec![inner])),
    }
}

/// Every row but the query-text row (which the lib test runs in-instance),
/// with its statements at `N` and `N + 1`.
fn rendered() -> String {
    let rows: Vec<Value> = input_caps::rows(MAX_QUERY_BYTES, MAX_NESTING_DEPTH as usize)
        .iter()
        .filter(|row| row.n != MAX_QUERY_BYTES)
        .map(|row| {
            json!({
                "cap": row.cap,
                "n": row.n,
                "preview": row.preview.iter().map(|f| f.kebab_name()).collect::<Vec<_>>(),
                "setup": row.setup,
                "answer": answer_json(row.answer, row.n),
                "atN": (row.build)(row.n),
                "overN": (row.build)(row.n + 1),
            })
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&json!({ "rows": rows })).expect("JSON");
    text.push('\n');
    text
}

#[test]
fn the_statement_file_is_written_for_the_node_test() {
    let path = std::env::var_os("RELATE_INPUT_CAP_STATEMENTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let target = std::env::var_os("CARGO_TARGET_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")
                });
            target.join("relate-wasm-tests/input-cap-statements.json")
        });
    std::fs::create_dir_all(path.parent().expect("a parent directory"))
        .expect("create the directory");
    std::fs::write(&path, rendered()).expect("write the statements");
}
