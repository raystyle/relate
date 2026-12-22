//! The exported JavaScript surface: `wasm-bindgen` wrappers around
//! `relate::Database` — compiled for wasm32 only, re-exported from the
//! crate root. The OPFS core it opens through lives in `super::opfs`,
//! which compiles on every target for its native unit tests.

mod handle;
mod request;

use js_sys::JsString;
use relate::{
    classify_wire, error_envelope, execute_wire_with_options_text, run_script_wire_text,
    Connection, OpenMode,
};
use relate_formatter::recording;
use wasm_bindgen::prelude::*;

use std::cell::RefCell;

use self::handle::{HandleState, LiveHandle, OpenBacking};
use self::request::{open_options, prepared_opfs, requested_mode, OpenRequest};
use crate::liveness;

#[wasm_bindgen(start)]
pub fn __start() {
    // A panic aborts the instance (ADR-0982): latch it dead before the abort,
    // then let the console hook report it.
    std::panic::set_hook(Box::new(|info| {
        liveness::mark_panicked();
        console_error_panic_hook::hook(info);
    }));
}

/// Opaque handle to a Relate database with one connection.
///
/// `new` is in-memory. [`RelateDb::open`] is an OPFS database (ADR-0145).
#[wasm_bindgen]
pub struct RelateDb {
    // `&self` methods over a cell, not `&mut self`: after a trap a `&mut self`
    // borrow flag stays set, and wasm-bindgen's shim would panic on the next
    // call before this crate's code could refuse it (ADR-0982).
    state: RefCell<HandleState>,
}

#[wasm_bindgen]
impl RelateDb {
    /// `readOnly` loads once and refuses writes (ADR-0136). Omit it, or pass
    /// false, to keep the writable open. `new RelateDb()` stays writable.
    /// `preview` is the typed preview opt-in (ADR-0719, ADR-0931) — a comma-separated
    /// feature-name list, the same grammar as the CLI's `--preview`; the
    /// only opt-in source a wasm host has, unioned at the open with the
    /// store's own `relate.yaml`. An unrecognized preview feature name is
    /// ignored with a `console.warn` naming the known features while valid
    /// names in the same list still take effect.
    /// `options` is a plain object of the engine knobs that are environment
    /// variables elsewhere (`maxTraversalDepth`, `expressionMemoryLimit`,
    /// `expressionMemoBudget`, `logicalGraphSizeLimit`,
    /// `concurrentLogicalWorkspaceLimit`, `safeMode`); an unknown key or a
    /// value the engine refuses fails the construction.
    #[wasm_bindgen(constructor)]
    pub fn new(
        read_only: Option<bool>,
        preview: Option<String>,
        options: Option<JsValue>,
    ) -> Result<RelateDb, JsValue> {
        require_live()?;
        let request = open_options(requested_mode(read_only), preview, options)?;
        Self::open_request(request, OpenBacking::Memory)
    }

    /// Open `opfs://<name>` in a dedicated worker (ADR-0145).
    ///
    /// `<name>` is one segment of 1–64 characters from `[A-Za-z0-9_-]`.
    /// On the page thread this rejects before touching OPFS. `readOnly`
    /// loads once and refuses writes (ADR-0136); omit it to stay writable.
    /// `preview` is the typed preview opt-in (ADR-0719, ADR-0931) — the same grammar
    /// as the constructor's, the only opt-in source a wasm host has,
    /// unioned at the open with the store's own `relate.yaml`. `options` is
    /// the constructor's engine-knob object.
    pub async fn open(
        uri: &str,
        read_only: Option<bool>,
        preview: Option<String>,
        options: Option<JsValue>,
    ) -> Result<RelateDb, JsValue> {
        require_live()?;
        let (request, vfs) =
            prepared_opfs(uri, requested_mode(read_only), preview, options).await?;
        Self::open_request(request, OpenBacking::Opfs(vfs))
    }

    /// Open the store a `.rl` bundle's bytes carry, as an ephemeral
    /// read-only view (ADR-0835, ADR-0836): `bytes` are the exact
    /// contents of a `.rl` single-file bundle — the host owns the
    /// `fetch()` that produced them — parsed in memory with no OPFS pool
    /// and no filesystem touch. The handle is read-only by construction:
    /// writes and `reset` refuse with the read-only refusal, exactly
    /// like a `readOnly` open. `preview` and `options` are the
    /// constructor's. A wasm32 build decodes bundles whose checkpoint is
    /// JSON or Markdown, or none yet; a Parquet-checkpoint bundle — the
    /// native default codec — refuses with the engine's
    /// codec-unavailable error, so browser-bound bundles publish with
    /// `relate clone --to-snapshot-format json`.
    #[wasm_bindgen(js_name = openBundle)]
    pub fn open_bundle(
        bytes: &[u8],
        preview: Option<String>,
        options: Option<JsValue>,
    ) -> Result<RelateDb, JsValue> {
        require_live()?;
        let request = open_options(OpenMode::ReadOnly, preview, options)?;
        Self::open_request(request, OpenBacking::Bundle(bytes))
    }

    /// Clone the store a `.rl` bundle's bytes carry into a writable OPFS
    /// store at `uri` (ADR-0836), and return its handle: the host owns
    /// the `fetch()`, the engine materializes the store — `bytes` are
    /// validated and the destination pool must be empty, so a name that
    /// already holds a store refuses with `clone destination already
    /// exists` and is left untouched. `preview` and `options` are the
    /// constructor's and ride the returned handle. Runs in a dedicated
    /// worker like [`Self::open`]. The bundle's checkpoint codec is
    /// kept; a wasm32 build decodes a JSON or Markdown checkpoint (or
    /// none yet), and a Parquet checkpoint refuses with the
    /// codec-unavailable error.
    #[wasm_bindgen(js_name = cloneBundle)]
    pub async fn clone_bundle(
        bytes: &[u8],
        uri: &str,
        preview: Option<String>,
        options: Option<JsValue>,
    ) -> Result<RelateDb, JsValue> {
        require_live()?;
        let (request, vfs) = prepared_opfs(uri, OpenMode::Writable, preview, options).await?;
        Self::open_request(request, OpenBacking::CloneBundle { bytes, vfs })
    }

    /// Export the store's committed state as the exact bytes of a `.rl`
    /// single-file bundle (ADR-0935) — the reverse of [`Self::openBundle`],
    /// returned as a `Uint8Array`. Export reads and never writes, so every
    /// live handle exports: an in-memory store, a live OPFS store, and the
    /// ephemeral read-only `openBundle` view. An open explicit transaction
    /// is excluded from the image and does not refuse — its writes stay
    /// staged, so the image is the last committed state. The bytes carry
    /// the handle's own checkpoint codec, the one `clone` keeps (ADR-0163)
    /// — JSON for an in-memory or OPFS store on wasm32, Markdown for a
    /// vault's bundle view (ADR-0877) — so this build's `openBundle`
    /// decodes what it exported. A handle parked by a failed reset refuses
    /// with the shared read-only refusal: the database it can see is the
    /// throwaway read-only sink, never a store the caller opened, so it
    /// hands back no bytes rather than an empty image that looks like the
    /// caller's store.
    #[wasm_bindgen(js_name = exportBundle)]
    pub fn export_bundle(&self) -> Result<Vec<u8>, JsValue> {
        let _call = enter_call()?;
        // The served verdict comes from the handle's own state: a parked
        // handle hands back no bytes, a live one exports whatever it holds.
        Ok(self
            .state
            .borrow()
            .export_database()?
            .export_bundle()
            .map_err(to_js_err)?)
    }

    /// Run one statement (`relate::execute_wire_with_options`, ADR-0816):
    /// its wire envelope. `options` is an optional object; `{ readOnly:
    /// true }` runs this statement under the read access mode on a
    /// writable handle — a statement that would write is refused as an
    /// `error` in the envelope with no stats, and the handle's mode is
    /// unchanged afterwards. An unknown key or wrong type is an `error`
    /// envelope too, and the statement does not run. `query` and
    /// `paramsJson` must be well-formed UTF-16 — the boundary rule
    /// `wire_string` enforces.
    pub fn execute(
        &self,
        query: JsString,
        params_json: Option<JsString>,
        options: Option<JsValue>,
    ) -> String {
        let _call = match liveness::enter() {
            Ok(call) => call,
            Err(dead) => return dead_envelope(dead),
        };
        match self.execute_inner(query, params_json, options) {
            Ok(envelope) => envelope,
            Err(message) => error_envelope(&message).to_string(),
        }
    }

    /// Bound each following statement to `ms` milliseconds (ADR-0815): past
    /// it the statement ends with the `TimedOut` envelope and the database
    /// stays usable. `0` or `undefined` clears the bound. The deadline is
    /// checked as the executor works, so a statement ends at its next poll,
    /// not mid-instruction.
    #[wasm_bindgen(js_name = setStatementTimeout)]
    pub fn set_statement_timeout(&self, ms: Option<f64>) -> Result<(), JsValue> {
        let _call = enter_call()?;
        let mut state = self.state.borrow_mut();
        let conn = state.conn_mut()?;
        let limit = statement_timeout(ms)?;
        conn.set_statement_timeout(limit);
        Ok(())
    }

    /// Register the host's cancel flag (ADR-0870): `signal` is an
    /// `Int32Array` over a `SharedArrayBuffer` whose element `0` the page
    /// sets (`Atomics.store(signal, 0, 1)`) to end the running statement
    /// with the `query cancelled` error; the database stays usable. The
    /// engine only reads the flag, so the host clears it
    /// (`Atomics.store(signal, 0, 0)`) once `execute` has settled. `null`
    /// or `undefined` clears the registration. A value that is not an
    /// `Int32Array` over a `SharedArrayBuffer` is refused. The flag is
    /// checked as the executor works, so a statement ends at its next
    /// poll, not mid-instruction.
    #[wasm_bindgen(js_name = setCancelSignal)]
    pub fn set_cancel_signal(&self, signal: Option<js_sys::Int32Array>) -> Result<(), JsValue> {
        let _call = enter_call()?;
        let mut state = self.state.borrow_mut();
        let conn = state.conn_mut()?;
        let signal = signal.map(cancel_signal).transpose()?;
        conn.set_cancel_signal(signal);
        Ok(())
    }

    /// Classify one statement without executing it (`relate::classify_wire`,
    /// ADR-0773): the wire envelope of the statement **as sent** — no
    /// columns or rows, the structured plan and the plan-time
    /// notifications, plus `queryType` (the plan-derived classification) and
    /// `writeRouted` (the conservative write-routing flag, ADR-0937) that the
    /// envelope carries only here. A caller-typed `PROFILE`
    /// classifies as the statement it wraps and never runs; a syntax
    /// error echoes the caller's own statement, caret included, exactly
    /// as `execute` reports it. `query` and `paramsJson` follow the
    /// well-formedness rule `wire_string` enforces, with the same
    /// `error` envelope refusal.
    pub fn classify(&self, query: JsString, params_json: Option<JsString>) -> String {
        let _call = match liveness::enter() {
            Ok(call) => call,
            Err(dead) => return dead_envelope(dead),
        };
        match self.classify_inner(query, params_json) {
            Ok(envelope) => envelope,
            Err(message) => error_envelope(&message).to_string(),
        }
    }

    /// Run a script of one or more statements (`relate::run_script_wire`,
    /// ADR-0131): one envelope per statement run, stopping after the first
    /// error; none for a blank or comment-only script. `script` and
    /// `paramsJson` follow the well-formedness rule `wire_string`
    /// enforces — a refusal is one `error` envelope and nothing runs,
    /// the undecodable params precedent.
    #[wasm_bindgen(js_name = executeScript)]
    pub fn execute_script(&self, script: JsString, params_json: Option<JsString>) -> Vec<String> {
        let _call = match liveness::enter() {
            Ok(call) => call,
            Err(dead) => return vec![dead_envelope(dead)],
        };
        match self.execute_script_inner(script, params_json) {
            Ok(envelopes) => envelopes,
            Err(message) => vec![error_envelope(&message).to_string()],
        }
    }

    /// Start an explicit transaction (ADR-0028, ADR-0775). Every
    /// `execute` / `executeScript` statement until the end runs inside
    /// it on the handle's one connection: reads see the pinned snapshot
    /// plus the transaction's own writes, per-statement stats are
    /// unchanged, and nothing is durable until [`Self::commit`]. Nested
    /// `begin` throws `already in a transaction`. `BEGIN` as Cypher is
    /// a parse error (ADR-0028 §8) — this method is the surface.
    pub fn begin(&self) -> Result<(), JsValue> {
        let _call = enter_call()?;
        Ok(self
            .state
            .borrow_mut()
            .conn_mut()?
            .begin()
            .map_err(to_js_err)?)
    }

    /// Durably commit the explicit transaction and return its bookmark
    /// (ADR-0502 §7): the engine's commit sequence spelled `relate:<n>`
    /// (ADR-0310), monotonic per store — or `undefined` when the
    /// transaction committed nothing (it wrote nothing): no bookmark is
    /// fabricated for a commit that crossed no WAL boundary. Throws `no
    /// transaction` when none is open, and `transaction failed; rollback
    /// required` when a statement error failed it.
    pub fn commit(&self) -> Result<Option<String>, JsValue> {
        let _call = enter_call()?;
        Ok(self
            .state
            .borrow_mut()
            .conn_mut()?
            .commit()
            .map_err(to_js_err)?)
    }

    /// Discard the explicit transaction's writes (ADR-0028): nothing is
    /// appended. Throws `no transaction` when none is open. Connection
    /// drop — including [`Self::reset`] — is the implicit rollback, so
    /// an open transaction is never checkpointed.
    pub fn rollback(&self) -> Result<(), JsValue> {
        let _call = enter_call()?;
        Ok(self
            .state
            .borrow_mut()
            .conn_mut()?
            .rollback()
            .map_err(to_js_err)?)
    }

    /// Force the module to die (the `trap-probe` test feature only):
    /// `"panic"` runs a Rust panic, anything else a bare WebAssembly trap
    /// that runs no Rust. Used to test the liveness latch.
    #[cfg(feature = "trap-probe")]
    #[wasm_bindgen(js_name = trapForTest)]
    pub fn trap_for_test(&self, how: &str) -> String {
        let _call = match liveness::enter() {
            Ok(call) => call,
            Err(dead) => return dead_envelope(dead),
        };
        if how == "panic" {
            panic!("trap probe: forced panic");
        }
        core::arch::wasm32::unreachable()
    }

    /// Reset to a fresh, empty store of the same backing, keeping the
    /// handle's own open request (ADR-0719: a reset never silently
    /// narrows the dialect). Read-only handles and handles closed by a
    /// failed reset refuse.
    pub fn reset(&self) -> Result<(), JsValue> {
        let _call = enter_call()?;
        Ok(self.state.borrow_mut().reset()?)
    }
}

impl RelateDb {
    fn execute_inner(
        &self,
        query: JsString,
        params_json: Option<JsString>,
        options: Option<JsValue>,
    ) -> Result<String, String> {
        let mut state = self.state.borrow_mut();
        let workspace_limit = state.workspace_limit();
        let (conn, query, params_json) =
            wire_statement(&mut state, "query", &query, params_json.as_ref())?;
        let options_json = json_text_from_js(options, "execute options")?;
        let _memory_guard = super::memory_guard::StatementMemoryGuard::arm(workspace_limit);
        Ok(execute_wire_with_options_text(
            conn,
            &query,
            params_json.as_deref(),
            options_json.as_deref(),
        ))
    }

    fn classify_inner(
        &self,
        query: JsString,
        params_json: Option<JsString>,
    ) -> Result<String, String> {
        let mut state = self.state.borrow_mut();
        let (conn, query, params_json) =
            wire_statement(&mut state, "query", &query, params_json.as_ref())?;
        Ok(classify_wire(conn, &query, params_json.as_deref()).to_string())
    }

    fn execute_script_inner(
        &self,
        script: JsString,
        params_json: Option<JsString>,
    ) -> Result<Vec<String>, String> {
        let mut state = self.state.borrow_mut();
        let workspace_limit = state.workspace_limit();
        let (conn, script, params_json) =
            wire_statement(&mut state, "script", &script, params_json.as_ref())?;
        let _memory_guard = super::memory_guard::StatementMemoryGuard::arm(workspace_limit);
        Ok(run_script_wire_text(conn, &script, params_json.as_deref()))
    }

    // The open runs under the in-flight guard, so a trap inside it latches the
    // module like any other call. The check is also what an async constructor
    // needs: it passed its first check before an `await` during which the
    // module may have died.
    fn open_request(request: OpenRequest, backing: OpenBacking<'_>) -> Result<RelateDb, JsValue> {
        let _call = enter_call()?;
        let live = backing.open(request.options)?;
        Ok(Self::from_live(live, &request.preview_warnings))
    }

    fn from_live(live: LiveHandle, request_warnings: &[relate::PreviewWarning]) -> RelateDb {
        emit_preview_warnings(request_warnings);
        emit_preview_warnings(live.preview_warnings());
        RelateDb {
            state: RefCell::new(HandleState::live(live)),
        }
    }
}

/// Begin a call into the engine, or refuse with the coded `Error` when the
/// instance is dead (ADR-0982).
fn enter_call() -> Result<liveness::CallGuard, JsValue> {
    liveness::enter().map_err(dead_error)
}

/// The constructors' liveness check: a dead instance opens nothing.
fn require_live() -> Result<(), JsValue> {
    liveness::require_live().map_err(dead_error)
}

/// The thrown refusal of a dead instance: an `Error` carrying the message and
/// the stable additive `code` property callers match on, never the text.
///
/// Decision (5) of ADR-0982 names a typed `RelateWasmDeadError` with a cause;
/// this plain `Error` is the interim shape, and the ADR's Later-references note
/// records that the typed error is deferred to the owner's breaking-change
/// window (the cause stays in the text and in [`liveness::Dead`]).
/// `docs/api/wasm/spec.md` documents this form.
fn dead_error(dead: liveness::Dead) -> JsValue {
    let error = js_sys::Error::new(&dead.message());
    js_sys::Reflect::set(
        &error,
        &JsValue::from_str("code"),
        &JsValue::from_str(liveness::DEAD_CODE),
    )
    .expect("setting a property on a fresh Error cannot fail");
    error.into()
}

/// The envelope refusal of a dead instance: the usual `error` text plus the
/// same stable `code` member.
fn dead_envelope(dead: liveness::Dead) -> String {
    let mut envelope = error_envelope(&dead.message());
    envelope
        .as_object_mut()
        .expect("the error envelope is an object")
        .insert("code".into(), liveness::DEAD_CODE.into());
    envelope.to_string()
}

fn wire_statement<'a>(
    state: &'a mut HandleState,
    what: &str,
    statement: &JsString,
    params_json: Option<&JsString>,
) -> Result<(&'a mut Connection, String, Option<String>), String> {
    let conn = state.conn_mut().map_err(js_error_message)?;
    let statement = wire_string(statement, what)?;
    let params_json = wire_optional_string(params_json, "paramsJson")?;
    Ok((conn, statement, params_json))
}

/// The `setCancelSignal` argument as the engine's flag (ADR-0870): refused
/// unless it is an `Int32Array` over a `SharedArrayBuffer`, which a page
/// that is not cross-origin isolated cannot construct.
fn cancel_signal(view: js_sys::Int32Array) -> Result<relate::CancelSignal, JsError> {
    relate::CancelSignal::new(view).ok_or_else(|| {
        JsError::new(
            "setCancelSignal: expected a non-empty Int32Array over a SharedArrayBuffer \
             (a cross-origin-isolated page, or Node, Deno or Bun, can construct one)",
        )
    })
}

/// The `setStatementTimeout` argument as a budget (ADR-0815): `None` clears
/// it; a negative, NaN or unrepresentable number of milliseconds is refused.
fn statement_timeout(ms: Option<f64>) -> Result<Option<std::time::Duration>, JsError> {
    let Some(ms) = ms else { return Ok(None) };
    let limit = std::time::Duration::try_from_secs_f64(ms / 1000.0).map_err(|_| {
        JsError::new(&format!(
            "setStatementTimeout: expected a finite, non-negative number of milliseconds, got {ms}"
        ))
    })?;
    // 0 is "no bound", the same answer the engine's own setter gives; a
    // positive value that rounds to zero is refused, never silently unbound.
    if ms > 0.0 && limit.is_zero() {
        return Err(JsError::new(&format!(
            "setStatementTimeout: {ms} ms is below the clock's resolution"
        )));
    }
    Ok((!limit.is_zero()).then_some(limit))
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = warn)]
    fn console_warn(s: &str);
}

fn emit_preview_warnings(warnings: &[relate::PreviewWarning]) {
    for warning in warnings {
        console_warn(&warning.to_string());
    }
}

/// A statement string's text at the one seam the exported statement
/// verbs' arguments cross (REL8-3302): wasm-bindgen's glue encodes a
/// `&str`/`String` argument with `TextEncoder`, which silently replaces
/// a lone UTF-16 surrogate with U+FFFD before Rust runs, so `execute`,
/// `classify` and `executeScript` take `JsString` — which crosses as a
/// handle — and check the pair structure here, where the true code
/// units are still visible. A value that is not a string at all, or one
/// carrying an unpaired surrogate, is refused with a message naming the
/// argument; a well-formed string converts losslessly. `paramsJson`
/// from `JSON.stringify` never trips the surrogate rule — it escapes
/// lone surrogates, and the engine's own JSON decode rejects the escape.
/// The remaining exported strings (`uri`, `preview`) keep the glue's
/// encoding: their own validators (the name grammar, the known preview
/// names) refuse what a substitution mangles.
fn wire_string(value: &JsString, what: &str) -> Result<String, String> {
    let js = JsValue::as_ref(value);
    if !js.is_string() {
        // `js_typeof` answers a JS string for any value, so the lossless
        // conversion cannot miss — the one invariant `expect` here.
        let kind = js
            .js_typeof()
            .as_string()
            .expect("typeof always answers a string");
        return Err(format!("{what} must be a string, got '{kind}'"));
    }
    if !value.is_valid_utf16() {
        return Err(format!(
            "{what} must be well-formed UTF-16: it contains a lone surrogate, \
             which would be silently replaced with U+FFFD at the WebAssembly \
             boundary; nothing was run"
        ));
    }
    Ok(String::from(value))
}

/// The optional form of [`wire_string`]: an absent `null`/`undefined`
/// argument stays no argument.
fn wire_optional_string(value: Option<&JsString>, what: &str) -> Result<Option<String>, String> {
    value.map(|text| wire_string(text, what)).transpose()
}

/// A JS options object as JSON text, the one seam both option objects
/// cross: `undefined` and `null` mean none, decided here once; a value
/// `JSON.stringify` cannot carry is an `<what> must be JSON-serializable`
/// message (the rejection is a JS TypeError — the raw seam's helper
/// reads it).
fn json_text_from_js(value: Option<JsValue>, what: &str) -> Result<Option<String>, String> {
    match value.filter(|v| !v.is_undefined() && !v.is_null()) {
        None => Ok(None),
        Some(object) => js_sys::JSON::stringify(&object)
            .map(|text| Some(String::from(text)))
            .map_err(|e| format!("{what} must be JSON-serializable: {}", js_value_message(e))),
    }
}

/// Render a script's envelopes (JSON strings, as `executeScript` returns
/// them) as a recording (ADR-0131, ADR-0132): JSON `{kind, text, table,
/// graph, stats}` from `relate_formatter::recording`. Throws on an envelope
/// that is not wire JSON.
#[wasm_bindgen(js_name = renderResult)]
pub fn render_result(envelopes: Vec<String>) -> Result<String, JsValue> {
    let _call = enter_call()?;
    let values = envelopes
        .iter()
        .map(|text| serde_json::from_str(text))
        .collect::<Result<Vec<serde_json::Value>, _>>()
        .map_err(to_js_err)?;
    Ok(recording::render(&values)
        .map(|r| r.to_json().to_string())
        .map_err(to_js_err)?)
}

fn to_js_err(err: impl std::fmt::Display) -> JsError {
    JsError::new(&err.to_string())
}

/// The one downcast-and-read at the raw seam: a `JsValue` its caller
/// knows by provenance to be a JS `Error` (a thrown error's carried
/// value, or `JSON::stringify`'s TypeError rejection) read as its
/// message text. The unchecked `js_sys::Error::from` crossing lives
/// here and nowhere else — callers holding the typed `JsError` go
/// through [`js_error_message`] instead.
fn js_value_message(value: JsValue) -> String {
    String::from(js_sys::Error::from(value).message())
}

/// The one extraction of a thrown JS error's message text: `JsError`
/// and `js_sys::Error` carry no `Display` on wasm32, so the text
/// crosses through the `JsValue` and back. `pub` for the smoke tests,
/// the policy's second consumer — a non-`#[wasm_bindgen]` item crosses
/// into no shipped npm artifact.
pub fn js_error_message(err: impl Into<JsValue>) -> String {
    js_value_message(err.into())
}

#[cfg(test)]
mod tests;
