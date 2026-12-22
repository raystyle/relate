//! REL8-3302's boundary-rule pins, one cluster in the `tests` module's
//! own child (the module file + child-directory split `bindings.rs`
//! itself uses): a JS string with a lone surrogate is refused at the
//! `wire_string` seam — never silently crossed as the U+FFFD the
//! TextEncoder encoding would substitute — across the three statement
//! verbs, both refusal sites (`query`/`script`, raw `paramsJson`), and
//! the escaped form's unchanged engine refusal. Valid surrogate pairs
//! crossing untouched pin the rule's other edge.

use js_sys::JsString;
use relate::OpenOptions;
use wasm_bindgen_test::wasm_bindgen_test;

use super::{assert_names, envelope_error, envelope_of, memory_handle};

/// One refusal pin, stated once for the whole cluster: the envelope's
/// `error` carries the argument-qualified head and the full authored
/// tail — no site supplies its own slice, so no copy can drift to a
/// shortened check.
fn assert_refusal(envelope: &serde_json::Value, argument: &str) {
    let head = format!("{argument} must be well-formed UTF-16");
    assert_names(
        envelope_error(envelope),
        &[head.as_str(), "lone surrogate", "U+FFFD", "nothing was run"],
    );
}

/// A JS string with ill-formed code units spliced between the two
/// ASCII halves — the one fixture builder for every refusal pin's
/// input (a Rust `String` cannot hold the shapes).
fn js_text_spliced(prefix: &str, units: &[u16], suffix: &str) -> JsString {
    let mut text: Vec<u16> = prefix.encode_utf16().collect();
    text.extend_from_slice(units);
    text.extend(suffix.encode_utf16());
    JsString::from_char_code(&text)
}

#[wasm_bindgen_test]
fn a_lone_surrogate_query_refuses_with_the_error_envelope_and_runs_nothing() {
    let ill_formed: [&[u16]; 3] = [
        &[0x61, 0xD800, 0x62], // "a\uD800b": an unpaired high surrogate
        &[0x61, 0xDC00],       // "a\uDC00": an unpaired low surrogate
        &[0xDC00, 0xD800],     // a reversed pair: each half stands alone
    ];
    let handle = memory_handle(OpenOptions::default());
    for shape in ill_formed {
        // Each shape rides inside a WRITE whose mangled text would
        // parse and run, so the count pin below actually fails on a
        // regression.
        let statement = js_text_spliced(r#"CREATE (:Nope {name: '"#, shape, "'})");
        let executed = envelope_of(&handle.execute(statement.clone(), None, None));
        assert_refusal(&executed, "query");

        // classify answers the same refusal, nothing classified.
        let classified = envelope_of(&handle.classify(statement, None));
        assert_refusal(&classified, "query");
    }

    // Nothing ran across every refusal, and the handle keeps answering.
    let count = envelope_of(&handle.execute(
        JsString::from("MATCH (n:Nope) RETURN count(n) AS c"),
        None,
        None,
    ));
    assert_eq!(
        count["rows"][0]["c"], 0,
        "no statement ran: a substituted surrogate would have created a :Nope"
    );
    let ok = envelope_of(&handle.execute(JsString::from("RETURN 1 AS n"), None, None));
    assert_eq!(ok["rows"][0]["n"], 1, "the handle is fine");
}

/// The params form of the same rule: a hand-built `paramsJson` string
/// carrying the raw code unit (not `JSON.stringify`'s escaped form) is
/// refused before the engine sees the text, and nothing runs.
#[wasm_bindgen_test]
fn a_raw_lone_surrogate_params_json_refuses_and_runs_nothing() {
    let handle = memory_handle(OpenOptions::default());
    let raw = || js_text_spliced(r#"{"p": "a"#, &[0xD800], r#"b"}"#);
    let envelope = envelope_of(&handle.execute(
        JsString::from("CREATE (:File {name: $p})"),
        Some(raw()),
        None,
    ));
    assert_refusal(&envelope, "paramsJson");

    // classify answers the same refusal for its paramsJson.
    let classified =
        envelope_of(&handle.classify(JsString::from("CREATE (:File {name: $p})"), Some(raw())));
    assert_refusal(&classified, "paramsJson");

    let count = envelope_of(&handle.execute(
        JsString::from("MATCH (f:File) RETURN count(f) AS c"),
        None,
        None,
    ));
    assert_eq!(count["rows"][0]["c"], 0, "no statement ran");
}

/// `JSON.stringify` escapes a lone surrogate, so its text crosses as
/// plain ASCII and the engine's own decode rejects it — the
/// pre-existing typed path, unchanged by the boundary rule.
#[wasm_bindgen_test]
fn a_json_escaped_lone_surrogate_params_json_keeps_the_engine_refusal() {
    let handle = memory_handle(OpenOptions::default());
    for text in [r#"{"p": "\ud800"}"#, r#"{"p": "\udc00"}"#] {
        let envelope = envelope_of(&handle.execute(
            JsString::from("RETURN $p AS p"),
            Some(JsString::from(text)),
            None,
        ));
        let error = envelope_error(&envelope);
        assert!(
            error.contains("invalid params JSON"),
            "the engine's decode refusal: {error}"
        );
    }
}

/// A surrogate pair is well-formed, so it crosses untouched — stored,
/// returned and classified as the character itself, whether the params
/// text carries the pair as raw code units or as the JSON escape form.
#[wasm_bindgen_test]
fn a_valid_surrogate_pair_crosses_untouched() {
    let handle = memory_handle(OpenOptions::default());
    let raw_pair: Vec<u16> = format!(r#"{{"p": "{}"}}"#, '\u{1F600}')
        .encode_utf16()
        .collect();
    for units in [
        raw_pair,
        r#"{"p": "\ud83d\ude00"}"#.encode_utf16().collect::<Vec<u16>>(),
    ] {
        let envelope = envelope_of(&handle.execute(
            JsString::from("CREATE (:Kept {name: $p})"),
            Some(JsString::from_char_code(&units)),
            None,
        ));
        assert!(envelope["error"].is_null(), "the pair decodes: {envelope}");
    }
    let found = envelope_of(&handle.execute(
        JsString::from("MATCH (k:Kept) RETURN k.name AS name"),
        None,
        None,
    ));
    assert_eq!(
        found["rows"][0]["name"], "\u{1F600}",
        "the pair stored as itself"
    );
    assert_eq!(
        found["rows"].as_array().unwrap().len(),
        2,
        "both forms landed"
    );

    // Classification binds pair parameters like any other.
    let classified = envelope_of(&handle.classify(
        JsString::from("MATCH (k:Kept {name: $p}) RETURN k"),
        Some(JsString::from(r#"{"p": "😀"}"#)),
    ));
    assert_eq!(classified["queryType"], "r");
    assert!(
        classified["error"].is_null(),
        "the pair binds: {classified}"
    );
}

/// One refusal case for the script grammar's table: the script to run,
/// its params, and the argument the refusal names.
struct RefusalCase {
    script: JsString,
    params: Option<JsString>,
    argument: &'static str,
}

/// The script grammar's refusal shape (the undecodable-params
/// precedent): a lone surrogate in `script` or a raw one in `paramsJson`
/// answers ONE error envelope and runs nothing — not one envelope per
/// statement, not a partial run.
#[wasm_bindgen_test]
fn an_execute_script_refuses_a_lone_surrogate_with_one_envelope() {
    let handle = memory_handle(OpenOptions::default());
    // Each case refuses one two-statement write script — the unit in the
    // script text, or in a raw paramsJson — whose mangled form would
    // answer two envelopes and create nodes, so every pin in the row
    // body actually fails on a regression. The count witness is the
    // global form the sibling pin in `tests.rs` uses.
    let rows = [
        RefusalCase {
            script: js_text_spliced(
                "CREATE (:Scripted); CREATE (:Scripted2 {name: '",
                &[0xD800],
                "'})",
            ),
            params: None,
            argument: "script",
        },
        RefusalCase {
            script: JsString::from("CREATE (:S {name: $p}); CREATE (:S2)"),
            params: Some(js_text_spliced(r#"{"p": ""#, &[0xDC00], r#""}"#)),
            argument: "paramsJson",
        },
    ];
    for case in rows {
        let envelopes = handle.execute_script(case.script, case.params);
        assert_eq!(envelopes.len(), 1, "one envelope, not one per statement");
        assert_refusal(&envelope_of(&envelopes[0]), case.argument);
        let count = envelope_of(&handle.execute(
            JsString::from("MATCH (n) RETURN count(n) AS c"),
            None,
            None,
        ));
        assert_eq!(count["rows"][0]["c"], 0, "no statement ran");
    }
}
