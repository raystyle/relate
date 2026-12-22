//! Browser smoke tests for the wasm-bindgen surface (ADR-0084).
//!
//! Run with `wasm-pack test --headless --firefox surfaces/relate-wasm`
//! (or `--chrome`). Native `cargo test` is a no-op because the crate is
//! `#![cfg(target_arch = "wasm32")]` (ADR-0085).

#![forbid(unsafe_code)]
#![cfg(target_arch = "wasm32")]

use js_sys::JsString;
use relate_wasm::{js_error_message, RelateDb};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::*;
use web_sys::{Blob, BlobPropertyBag, Url, Worker, WorkerOptions, WorkerType};

wasm_bindgen_test_configure!(run_in_browser);

/// The `{ maxTraversalDepth }` options object a browser host passes to the constructor.
fn options_with_max_traversal_depth(depth: u32) -> js_sys::Object {
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"maxTraversalDepth".into(), &depth.into()).unwrap();
    options
}

/// Decode a wire envelope.
fn envelope_of(text: &str) -> serde_json::Value {
    serde_json::from_str(text).expect("wire envelope")
}

/// One string field of the object a worker phase posted; an absent or
/// non-string field reads as empty, so a malformed post fails the
/// assertion that consumes it.
fn string_field(data: &JsValue, key: &str) -> String {
    js_sys::Reflect::get(data, &JsValue::from_str(key))
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default()
}

/// The boolean twin of [`string_field`].
fn bool_field(data: &JsValue, key: &str) -> bool {
    js_sys::Reflect::get(data, &JsValue::from_str(key))
        .ok()
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// A random OPFS store name with a one-letter test prefix.
fn unique_store_name(prefix: char) -> String {
    format!(
        "{prefix}{:08x}",
        (js_sys::Math::random() * 0xffff_ffff_u32 as f64) as u32
    )
}

#[wasm_bindgen_test]
fn an_options_object_reaches_the_engine_and_a_bad_key_is_refused() {
    // The default 500-hop ceiling refuses *1..700; the options object raises it.
    let stmt = "MATCH (a)-[*1..700]->(b) RETURN count(*) AS c";
    let plain = RelateDb::new(None, None, None).expect("open :memory:");
    let plain_out = plain.execute(JsString::from(stmt), None, None);
    assert!(plain_out.contains("traversal"), "default refuses");
    assert!(
        !plain_out.contains("--max-traversal-depth"),
        "browser error must not name CLI flag: {plain_out}"
    );

    let raised = RelateDb::new(
        None,
        None,
        Some(options_with_max_traversal_depth(800).into()),
    )
    .expect("open with options");
    assert!(
        !raised
            .execute(JsString::from(stmt), None, None)
            .contains("traversal"),
        "raised admits"
    );

    let bad = js_sys::Object::new();
    js_sys::Reflect::set(&bad, &"maxTraversalDept".into(), &800.into()).unwrap();
    let err = match RelateDb::new(None, None, Some(bad.into())) {
        Ok(_) => panic!("an unknown key must refuse"),
        Err(e) => e,
    };
    assert!(js_error_message(err).contains("maxTraversalDept"));
}

#[wasm_bindgen_test]
fn return_one_round_trip() {
    let db = RelateDb::new(None, None, None).expect("open :memory:");
    let raw = db.execute(JsString::from("RETURN 1 AS n"), None, None);
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    assert_eq!(v["columns"], serde_json::json!(["n"]));
    assert_eq!(v["rows"], serde_json::json!([{"n": 1}]));
    assert!(v["error"].is_null(), "unexpected error: {raw}");
}

#[wasm_bindgen_test]
fn read_only_rejects_writes() {
    let db = RelateDb::new(Some(true), None, None).expect("open :memory:");
    let raw = db.execute(JsString::from("RETURN 1 AS n"), None, None);
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    assert!(v["error"].is_null(), "{raw}");
    let raw = db.execute(JsString::from("CREATE ()"), None, None);
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    let err = v["error"].as_str().unwrap_or("");
    assert!(err.contains("read-only"), "{raw}");
    let reset_err = db.reset().expect_err("read-only reset must not wipe");
    assert!(
        js_error_message(reset_err).contains("read-only"),
        "reset must refuse a read-only handle"
    );

    let writable = RelateDb::new(None, None, None).expect("open :memory:");
    let raw = writable.execute(JsString::from("CREATE ()"), None, None);
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    assert!(v["error"].is_null(), "{raw}");
}

#[wasm_bindgen_test]
fn execute_read_only_option_refuses_a_write_for_one_call() {
    let db = RelateDb::new(None, None, None).expect("open :memory:");
    let opts = |json: &str| js_sys::JSON::parse(json).expect("options object");
    let env = |raw: String| -> serde_json::Value { serde_json::from_str(&raw).expect("envelope") };

    let refused = env(db.execute(
        JsString::from("CREATE (:N)"),
        None,
        Some(opts(r#"{"readOnly":true}"#)),
    ));
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("read access mode"),
        "{refused}"
    );
    // The handle is writable again on the next plain call.
    assert!(env(db.execute(JsString::from("CREATE (:N)"), None, None))["error"].is_null());
    // Reads run read-only; one Node exists, the refused write left nothing.
    let read = env(db.execute(
        JsString::from("MATCH (n:N) RETURN count(n) AS c"),
        None,
        Some(opts(r#"{"readOnly":true}"#)),
    ));
    assert_eq!(read["rows"][0]["c"], 1, "{read}");
    // An unknown key is an error envelope and nothing runs.
    let bad = env(db.execute(
        JsString::from("CREATE (:N)"),
        None,
        Some(opts(r#"{"readonly":true}"#)),
    ));
    assert!(bad["error"].as_str().unwrap().contains("readonly"), "{bad}");
}

#[wasm_bindgen_test]
fn syntax_error_is_wire_envelope_not_panic() {
    let db = RelateDb::new(None, None, None).expect("open :memory:");
    let raw = db.execute(JsString::from("NOT CYPHER"), None, None);
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    assert!(v["error"].is_string(), "expected error envelope, got {raw}");
    // A typed engine error returns normally; the wasm-bindgen `&mut self`
    // RefCell guard drops with the call, so a follow-up call must not trip
    // "recursive use of an object detected".
    let raw2 = db.execute(JsString::from("RETURN 2 AS n"), None, None);
    let v2: serde_json::Value = serde_json::from_str(&raw2).expect("wire envelope");
    assert_eq!(v2["rows"], serde_json::json!([{"n": 2}]));
}

#[wasm_bindgen_test]
fn reset_discards_data() {
    let db = RelateDb::new(None, None, None).expect("open :memory:");
    let seed_raw = db.execute(JsString::from("CREATE (:N)"), None, None);
    let seeded: serde_json::Value = serde_json::from_str(&seed_raw).expect("wire envelope");
    assert!(seeded["error"].is_null(), "seeding failed: {seeded}");
    db.reset().expect("reset opens a fresh :memory:");
    let raw = db.execute(JsString::from("MATCH (n) RETURN count(n) AS c"), None, None);
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    assert_eq!(v["rows"], serde_json::json!([{"c": 0}]));
}

/// The build script for a chain of `n` `NEXT_TO` hops over nodes `C {id: 0..=n}`:
/// two statements (nodes, then hops). One statement rebinding `i` is not valid
/// Cypher (`VariableAlreadyBound`), and before the engine refused it the second
/// `UNWIND` multiplied every node row into a duplicate set of hops, so the
/// walks counted more than one trail.
fn chain_script(n: u32) -> String {
    format!(
        "UNWIND range(0, {n}) AS i CREATE (:C {{id: i}}); \
         UNWIND range(0, {last}) AS i \
         MATCH (a:C {{id: i}}), (b:C {{id: i + 1}}) CREATE (a)-[:NEXT_TO]->(b)",
        last = n - 1
    )
}

/// Run `script` and fail with the first statement's error, so a fixture that
/// does not build is not mistaken for a walk failure.
fn assert_script_ok(db: &mut RelateDb, script: &str) {
    for envelope in db.execute_script(JsString::from(script), None) {
        let v = envelope_of(&envelope);
        assert!(v["error"].is_null(), "fixture failed: {envelope}");
    }
}

/// Run each `(label, query)` and assert it returns the single count 1.
fn assert_each_walk_counts_one(db: &mut RelateDb, cases: &[(&str, &str)]) {
    for (label, query) in cases {
        let raw = db.execute(JsString::from(*query), None, None);
        let v = envelope_of(&raw);
        assert!(v["error"].is_null(), "{label} failed: {raw}");
        assert_eq!(
            v["rows"],
            serde_json::json!([{"c": 1}]),
            "{label}: exactly one trail reaches the filtered end"
        );
    }
}

/// ADR-0758: a deep var-length walk to a filtered endpoint is
/// stack-safe on the wasm32 stack — the recursive engine it replaced
/// overflowed at ~450 hops ("Maximum call stack size exceeded") on
/// exactly this shape, because the answer (a path count) is one the
/// frontier declines and the walk engine must serve. 600 hops here, on
/// every spelling the machine serves.
#[wasm_bindgen_test]
fn deep_var_length_walks_to_filtered_endpoints_do_not_overflow_the_stack() {
    let mut db = RelateDb::new(None, None, None).expect("open :memory:");
    assert_script_ok(&mut db, &chain_script(600));
    assert_each_walk_counts_one(
        &mut db,
        &[
            (
                "bracket",
                "MATCH (s:C {id: 0})-[:NEXT_TO*]->(e:C {id: 600}) RETURN count(*) AS c",
            ),
            (
                "postfix",
                "MATCH (s:C {id: 0})-[:NEXT_TO]->*(e:C {id: 600}) RETURN count(*) AS c",
            ),
            (
                "qpp group",
                "MATCH (s:C {id: 0}) (()-[:NEXT_TO]->()){1,} (e:C {id: 600}) RETURN count(*) AS c",
            ),
        ],
    );
}

/// ADR-0843: the raised bound reaches the browser's walkers. A 2,500-hop
/// chain (past the retired 2,000 ceiling) walks on the wasm32 stack through
/// the constructor's `maxTraversalDepth` — the #1156 repro's shape, deeper.
#[wasm_bindgen_test]
fn a_deep_walk_runs_past_the_retired_ceiling_with_a_raised_bound() {
    let mut db = RelateDb::new(
        None,
        None,
        Some(options_with_max_traversal_depth(3000).into()),
    )
    .expect("open with options");
    assert_script_ok(&mut db, &chain_script(2500));
    assert_each_walk_counts_one(
        &mut db,
        &[
            (
                "classic",
                "MATCH (s:C {id: 0})-[:NEXT_TO*1..2500]->(e:C {id: 2500}) RETURN count(*) AS c",
            ),
            (
                "qpp group",
                "MATCH (s:C {id: 0}) (()-[:NEXT_TO]->()){1,2500} (e:C {id: 2500}) RETURN count(*) AS c",
            ),
        ],
    );
}

#[wasm_bindgen_test]
fn execute_script_runs_each_statement() {
    let db = RelateDb::new(None, None, None).expect("open :memory:");
    let envelopes = db.execute_script(
        JsString::from("CREATE (:N {s: 'a;b'}); // note ; here\nCREATE (:N);\n// trailing comment"),
        None,
    );
    assert_eq!(envelopes.len(), 2, "got {envelopes:?}");
    let raw = db.execute(
        JsString::from("MATCH (n:N) RETURN count(n) AS c"),
        None,
        None,
    );
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    assert_eq!(v["rows"], serde_json::json!([{"c": 2}]));
    assert!(db
        .execute_script(JsString::from("  // only a comment "), None)
        .is_empty());
    let failed = db.execute_script(JsString::from("CREATE (:N); RETURN 1 +; CREATE (:N)"), None);
    assert_eq!(failed.len(), 2, "stops after the first error: {failed:?}");
}

/// Two layers, pinned separately: the wire envelope
/// (`RelateDb::execute`) always carries the `notifications` array —
/// empty on a plain run, the EXPLAIN plan-time list otherwise — and the
/// recording renderer (`renderResult`,
/// `relate_formatter::recording`) reads only the envelope's
/// `columns`/`rows`. An EXPLAIN envelope has neither since ADR-0359 (the
/// plan rides `QueryResult.plan`), so it renders the `(no rows)` text with
/// no table — while the notification list riding the same envelope is not
/// treated as a malformed envelope.
#[wasm_bindgen_test]
fn wire_envelope_carries_notifications() {
    let db = RelateDb::new(None, None, None).expect("open :memory:");
    let raw = db.execute(JsString::from("RETURN 1 AS n"), None, None);
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    assert_eq!(v["notifications"], serde_json::json!([]), "{raw}");

    db.execute(JsString::from("CREATE (:Person), (:City)"), None, None);
    let raw = db.execute(
        JsString::from("EXPLAIN MATCH (a:Person), (b:City) RETURN a, b"),
        None,
        None,
    );
    let v: serde_json::Value = serde_json::from_str(&raw).expect("wire envelope");
    assert!(v["error"].is_null(), "query error: {raw}");
    let notifications = v["notifications"]
        .as_array()
        .expect("the envelope always carries the notifications array");
    assert_eq!(notifications.len(), 1, "{raw}");
    assert_eq!(
        notifications[0]["code"],
        serde_json::json!("Neo.ClientNotification.Statement.CartesianProduct")
    );
    assert_eq!(notifications[0]["gql_status"], serde_json::json!("03N90"));

    let recording = relate_wasm::render_result(vec![raw]).expect("recording");
    let r: serde_json::Value = serde_json::from_str(&recording).expect("recording JSON");
    assert_eq!(r["kind"], "table");
    assert_eq!(
        r["text"],
        serde_json::json!("(no rows)"),
        "the recording renderer reads columns/rows, and EXPLAIN has none: {recording}"
    );
    assert!(
        r["table"].is_null(),
        "an EXPLAIN envelope yields no recording table: {recording}"
    );
}

#[wasm_bindgen_test]
fn render_result_renders_a_recording() {
    let db = RelateDb::new(None, None, None).expect("open :memory:");
    let envelopes = db.execute_script(JsString::from("CREATE (:N); RETURN 1 AS n"), None);
    let raw = relate_wasm::render_result(envelopes).expect("recording");
    let r: serde_json::Value = serde_json::from_str(&raw).expect("recording JSON");
    assert_eq!(r["kind"], "table");
    assert_eq!(
        r["text"],
        "| n |\n|---|\n| 1 |\n1 row · nodes created: 1, labels added: 1"
    );
    assert_eq!(r["table"]["rows"], serde_json::json!([["1"]]));
}

#[wasm_bindgen_test]
async fn opfs_open_on_the_page_requires_a_worker() {
    let err = match RelateDb::open("opfs://page", None, None, None).await {
        Ok(_) => panic!("page thread must not open OPFS"),
        Err(err) => err,
    };
    let msg = js_error_message(err);
    assert!(msg.contains("dedicated worker"), "{msg}");
}

#[wasm_bindgen_test]
async fn opfs_open_rejects_a_bad_name_before_touching_storage() {
    let err = match RelateDb::open("opfs://../x", None, None, None).await {
        Ok(_) => panic!("bad OPFS name must be rejected"),
        Err(err) => err,
    };
    let msg = js_error_message(err);
    assert!(msg.contains("[A-Za-z0-9_-]"), "{msg}");
}

#[wasm_bindgen_test]
async fn opfs_worker_reopens_a_committed_node() {
    let glues = glue_urls();
    assert!(!glues.is_empty(), "no script URLs to load in the worker");
    let name = unique_store_name('s');
    let created = worker_phase(&glues, &name, "create").await;
    assert!(created.ok, "create failed: {}", created.message);
    let read = worker_phase(&glues, &name, "read").await;
    assert!(read.ok, "read failed: {}", read.message);
    let raw = string_field(&read.data, "raw");
    let body = envelope_of(&raw);
    assert!(body["error"].is_null(), "query error: {raw}");
    assert_eq!(body["rows"], serde_json::json!([{ "c": 1 }]));
}

/// ADR-0935: an OPFS store's `exportBundle` bytes clone back into a second
/// OPFS name and read the same rows. Both halves need a dedicated worker
/// (the sync access handles), so the export and the clone run in one.
#[wasm_bindgen_test]
async fn an_exported_opfs_bundle_clones_into_opfs_with_the_same_rows() {
    let glues = glue_urls();
    assert!(!glues.is_empty(), "no script URLs to load in the worker");
    let name = unique_store_name('x');
    let created = worker_phase(&glues, &name, "create").await;
    assert!(created.ok, "create failed: {}", created.message);
    let cloned = worker_phase(&glues, &name, "clone").await;
    assert!(cloned.ok, "clone failed: {}", cloned.message);
    let raw = string_field(&cloned.data, "raw");
    let clone_raw = string_field(&cloned.data, "cloned");
    let source = envelope_of(&raw);
    let body = envelope_of(&clone_raw);
    assert!(source["error"].is_null(), "source query error: {raw}");
    assert!(body["error"].is_null(), "clone query error: {clone_raw}");
    assert_eq!(
        body["rows"], source["rows"],
        "the clone reads the same rows"
    );
    assert_eq!(body["rows"], serde_json::json!([{ "k": 1 }]));
}

/// One worker phase's reply: the shared `ok`/`message` plus the whole
/// posted object, whose phase-specific payload (`raw`, `cloned`, …) is
/// read by key at the assertion site — a new phase adds a key, not a
/// struct field.
struct Phase {
    ok: bool,
    message: String,
    data: JsValue,
}

async fn worker_phase(glues: &[String], name: &str, phase: &str) -> Phase {
    let options = BlobPropertyBag::new();
    options.set_type("text/javascript");
    let parts = js_sys::Array::of1(&JsValue::from_str(WORKER_JS));
    let blob = Blob::new_with_str_sequence_and_options(&parts, &options).expect("worker blob");
    let url = Url::create_object_url_with_blob(&blob).expect("blob url");
    let worker_options = WorkerOptions::new();
    worker_options.set_type(WorkerType::Module);
    let worker = Worker::new_with_options(&url, &worker_options).expect("worker");
    let listener = worker.clone();
    let incoming = js_sys::Promise::new(&mut |resolve, _reject| {
        let closure = Closure::once(move |event: web_sys::MessageEvent| {
            let _ = resolve.call1(&JsValue::NULL, &event.data());
        });
        listener.set_onmessage(Some(closure.as_ref().unchecked_ref()));
        closure.forget();
    });
    let payload = js_sys::Object::new();
    let glue_list = js_sys::Array::new();
    for glue in glues {
        glue_list.push(&JsValue::from_str(glue));
    }
    js_sys::Reflect::set(&payload, &"glues".into(), &glue_list).unwrap();
    js_sys::Reflect::set(&payload, &"name".into(), &JsValue::from_str(name)).unwrap();
    js_sys::Reflect::set(&payload, &"phase".into(), &JsValue::from_str(phase)).unwrap();
    worker.post_message(&payload).expect("post to worker");
    let data = JsFuture::from(incoming).await.expect("worker message");
    worker.terminate();
    let _ = Url::revoke_object_url(&url);
    Phase {
        ok: bool_field(&data, "ok"),
        message: string_field(&data, "message"),
        data,
    }
}

/// Modules the worker can `import()` looking for `RelateDb.open`.
///
/// `wasm-pack test` loads the generated glue with an extensionless import
/// (`from './wasm-bindgen-test'`). The browser records that URL, which does
/// not contain `.js`. `run.js` is the test driver: evaluating it starts the
/// suite, and snippet modules are the OPFS helpers, not the glue.
fn glue_urls() -> Vec<String> {
    let Some(window) = web_sys::window() else {
        return Vec::new();
    };
    let Some(perf) = window.performance() else {
        return Vec::new();
    };
    let entries = perf.get_entries_by_type("resource");
    let mut glue = Vec::new();
    let mut scripts = Vec::new();
    for entry in entries.iter() {
        let Some(name) = js_sys::Reflect::get(&entry, &"name".into())
            .ok()
            .and_then(|value| value.as_string())
        else {
            continue;
        };
        if name.contains("snippets/") {
            continue;
        }
        let file = resource_file(&name);
        if file == "run.js" {
            continue;
        }
        if !file.contains('.') {
            glue.push(name);
        } else if file.ends_with(".js") {
            scripts.push(name);
        }
    }
    glue.append(&mut scripts);
    glue
}

fn resource_file(url: &str) -> &str {
    let path = url.split('?').next().unwrap_or(url);
    path.rsplit('/').next().unwrap_or(path)
}

const WORKER_JS: &str = r#"
self.onmessage = async (event) => {
  const data = event.data;
  try {
    let mod = null;
    let glueUrl = null;
    const errors = [];
    for (const url of data.glues) {
      try {
        const candidate = await import(url);
        if (candidate.RelateDb && typeof candidate.RelateDb.open === 'function') {
          mod = candidate;
          glueUrl = url;
          break;
        }
      } catch (err) {
        errors.push(String(err && err.message || err));
      }
    }
    if (!mod) throw new Error('glue not found: ' + errors.join(' | '));
    // The test runner's init has no default wasm path. A relative path would
    // resolve against this blob worker, so name the sibling of the glue URL.
    if (typeof mod.default === 'function') {
      await mod.default({
        module_or_path: new URL('wasm-bindgen-test_bg.wasm', glueUrl),
      });
    }
    const db = await mod.RelateDb.open('opfs://' + data.name);
    if (data.phase === 'create') {
      const raw = db.execute('CREATE (:Kept {k: 1})', null);
      const body = JSON.parse(raw);
      if (body.error) throw new Error(body.error);
      db.free();
      self.postMessage({ ok: true });
    } else if (data.phase === 'clone') {
      // ADR-0935: export the live OPFS store, clone the bytes into a second
      // OPFS name, and read the same rows from the source and the clone.
      const bytes = db.exportBundle();
      const source = db.execute('MATCH (n:Kept) RETURN n.k AS k', null);
      db.free();
      const clone = await mod.RelateDb.cloneBundle(bytes, 'opfs://' + data.name + 'c');
      const cloned = clone.execute('MATCH (n:Kept) RETURN n.k AS k', null);
      clone.free();
      self.postMessage({ ok: true, raw: source, cloned });
    } else {
      const raw = db.execute('MATCH (n:Kept) RETURN count(n) AS c', null);
      db.free();
      self.postMessage({ ok: true, raw });
    }
  } catch (err) {
    // Firefox's stack is only "fn@url:line:col" and omits the exception
    // text. Chrome's stack already starts with the message.
    const message = (err && err.message) || String(err);
    const stack = (err && err.stack) || '';
    const hidden = stack && stack.indexOf(message) === -1;
    const text = hidden ? message + '\n' + stack : (stack || message);
    self.postMessage({ ok: false, message: text });
  }
};
"#;

/// ADR-0982: every statement-body and expression nest, at the documented
/// parser cap, either runs or is refused with the typed nesting error. It
/// never overflows the host's call stack (a trap here would kill the test
/// page): the joint host-stack budget refuses first. The browser this runs
/// in is the host-stack measurement for that browser.
#[wasm_bindgen_test]
fn deep_nests_are_refused_with_a_typed_error_not_a_stack_overflow() {
    let r = |s: &str, n: usize| s.repeat(n);
    let nests = [
        format!("RETURN {}1{}", r("(", 499), r(")", 499)),
        format!("RETURN {}1{}", r("abs(", 499), r(")", 499)),
        format!("RETURN {}1{}", r("EXISTS { RETURN ", 499), r(" }", 499)),
        format!("RETURN {}1{}", r("COUNT { RETURN ", 499), r(" }", 499)),
        format!("RETURN {}1{}", r("COLLECT { RETURN ", 499), r(" }", 499)),
        format!(
            "{}RETURN 1 AS x{}",
            r("CALL { ", 499),
            r(" } RETURN x", 499)
        ),
        format!(
            "{}CREATE (:A){}",
            r("FOREACH (x IN [1] | ", 499),
            r(")", 499)
        ),
        format!(
            "{}RETURN 1 AS x{}",
            r("WHEN true THEN { ", 499),
            r(" }", 499)
        ),
    ];
    for query in &nests {
        let db = RelateDb::new(None, None, None).expect("open :memory:");
        let out = db.execute(JsString::from(query.as_str()), None, None);
        let envelope = envelope_of(&out);
        let error = envelope["error"].as_str().unwrap_or("");
        assert!(
            error.contains("host stack budget"),
            "a 499-level nest is refused by the host-stack budget, got: {error}"
        );
    }
}
