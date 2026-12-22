//! Wire adapters and error metadata shared by the language bindings (the C ABI
//! clients, Python, and the browser surface). [`binding_error_metadata`] is the single
//! source of truth for the *bindings'* error class names — including OpenCypher
//! error names nested inside an outer message, resolved through the one
//! canonical scan — so bindings must not re-scan error strings themselves.
//! The classification *facts* (the Neo4j code, the GQLSTATUS, the stage, the
//! retryable bit) are not here at all: they are single-sourced in
//! `relate_error::error_info` (ADR-0502 §2), which this crate re-exports
//! as [`error_info`](crate::error_info).

use std::collections::BTreeMap;

use indexmap::IndexMap;

use relate_error::{nested_error_class, NestedErrorClass};
use relate_model::serde_value::try_json_to_param_value;
use relate_model::wire;
use relate_storage::{cypher_to_value, plan_value_to_cypher, value_to_cypher};

use crate::{ArithmeticFailure, Connection, Error, QueryResult, QueryStats, Value};

/// Convert positional planner rows to the named Relate value rows used by
/// language bindings and Arrow conversion.
pub fn query_result_to_cypher_rows(
    result: &QueryResult,
) -> Vec<IndexMap<String, relate_model::CypherValue>> {
    (0..result.rows.len())
        .map(|index| query_result_row_to_cypher(result, index))
        .collect()
}

/// One positional row of `result` as a named Relate value row — the single
/// row [`query_result_to_cypher_rows`] repeats, for a surface that renders
/// only a prefix of a large result (the MCP result cap, ADR-0880).
///
/// # Panics
///
/// If `index` is past the result's rows, or a row is not rectangular (an
/// engine contract break).
pub fn query_result_row_to_cypher(
    result: &QueryResult,
    index: usize,
) -> IndexMap<String, relate_model::CypherValue> {
    let row = &result.rows[index];
    result
        .header
        .columns
        .iter()
        .enumerate()
        .map(|(i, column)| {
            // Engine rows are rectangular by contract (the same invariant
            // `stamp_column_types` enforces); a short row is a contract
            // break, not a null.
            let value = row
                .get(i)
                .expect("engine rows are rectangular: one value per column");
            (column.clone(), value_to_cypher(value))
        })
        .collect()
}

/// Stable Relate wire stats: the one rendering of a statement's counters
/// for every surface (HTTP, FFI, Python, MCP, WASM and Bolt, ADR-0309), with
/// Neo4j's update-counter semantics: labels count per node,
/// `properties_set` counts every property write (a `REMOVE n.p` included),
/// and the schema counters are the engine's index and constraint DDL counts.
pub fn query_stats_to_wire(stats: &QueryStats) -> relate_model::wire::WireStatsSnapshot {
    // Every counter is invariantly non-negative — the executor only
    // accumulates counts (an `IF NOT EXISTS` no-op yields 0, never a
    // negative). The i64 → u64 boundary states that invariant instead of
    // clamping it, so a counter that ever went negative fails loudly here
    // rather than reporting a silent 0.
    let count = |n: i64| u64::try_from(n).expect("update counters are non-negative");
    relate_model::wire::WireStatsSnapshot {
        nodes_created: count(stats.nodes_created),
        nodes_deleted: count(stats.nodes_deleted),
        relationships_created: count(stats.relationships_created),
        relationships_deleted: count(stats.relationships_deleted),
        properties_set: count(stats.properties_written),
        labels_added: count(stats.node_labels_added),
        labels_removed: count(stats.node_labels_removed),
        indexes_added: count(stats.indexes_added),
        indexes_removed: count(stats.indexes_removed),
        constraints_added: count(stats.constraints_added),
        constraints_removed: count(stats.constraints_removed),
    }
}

/// Decode a JSON object of query parameters, as the bindings receive them.
///
/// Every nested JSON object, including one containing `__type`, is an
/// ordinary parameter map (`try_json_to_param_value`); typed values are
/// constructed in Cypher, e.g. `point($coords)` or `date($iso)`. Invalid
/// JSON, a non-object, and unrepresentable numbers are errors that name the
/// parameter.
///
/// ```
/// use relate::{params_from_json, Value};
///
/// let params = params_from_json(r#"{"n": 1.0, "p": {"__type": "point"}}"#).unwrap();
/// assert_eq!(params["n"], Value::Float(1.0));
/// assert!(matches!(params["p"], Value::Map(_)));
/// assert!(params_from_json("[1]").unwrap_err().contains("JSON object"));
/// assert!(params_from_json(r#"{"n": 18446744073709551616}"#)
///     .unwrap_err()
///     .contains("integer exceeds i64 range"));
/// assert!(params_from_json(r#"{"n": 1e20}"#).is_ok());
/// ```
pub fn params_from_json(text: &str) -> Result<BTreeMap<String, Value>, String> {
    relate_model::serde_value::check_integer_tokens(text.as_bytes())
        .map_err(|e| format!("invalid params JSON: {e}"))?;
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) => params_from_value(&value),
        Err(e) => Err(format!("invalid params JSON: {e}")),
    }
}

/// Decode query parameters from an already-parsed JSON value, as surfaces
/// that hold a parsed request body (the HTTP Query API, the MCP server)
/// receive them. The typed sibling of [`params_from_json`], sharing its
/// conversion: the value must be an object; every nested object, including
/// one containing `__type`, is an ordinary parameter map
/// (`try_json_to_param_value`); typed values are constructed in Cypher,
/// e.g. `point($coords)` or `date($iso)`. A non-object and unrepresentable
/// numbers are errors that name the parameter.
///
/// ```
/// use relate::{params_from_value, Value};
///
/// let params = params_from_value(&serde_json::json!({"n": 1.0, "p": {"__type": "point"}})).unwrap();
/// assert_eq!(params["n"], Value::Float(1.0));
/// assert!(matches!(params["p"], Value::Map(_)));
/// assert!(params_from_value(&serde_json::json!([1])).unwrap_err().contains("JSON object"));
/// ```
pub fn params_from_value(value: &serde_json::Value) -> Result<BTreeMap<String, Value>, String> {
    match value {
        serde_json::Value::Object(map) => params_from_map(map),
        _ => Err("params must be a JSON object".to_string()),
    }
}

/// The map-taking fold `params_from_value` wraps: callers that already
/// hold the parameters as a JSON map skip the `Value` re-wrap (and its
/// clone) — the HTTP plain fold and the MCP tools (ADR-0425).
///
/// ```
/// use relate::{params_from_map, Value};
///
/// let map = serde_json::json!({"n": 1.0, "p": {"__type": "point"}});
/// let params = params_from_map(map.as_object().unwrap()).unwrap();
/// assert_eq!(params["n"], Value::Float(1.0));
/// assert!(matches!(params["p"], Value::Map(_)));
/// ```
pub fn params_from_map(
    map: &serde_json::Map<String, serde_json::Value>,
) -> Result<BTreeMap<String, Value>, String> {
    params_from_map_with(map, plain_param_value)
}

/// The plain fold's one value decoder: a JSON value to the engine value the
/// plain (and typed) parameter dialects bind — every nested object, even one
/// with a `__type` key, is an ordinary map, and typed values are built in
/// Cypher. [`params_from_map`] and a dialect that decodes its own non-JSON
/// shapes (the HTTP typed fold uses it for every leaf it does not special-
/// case) share it, so the two cannot bind different values.
///
/// ```
/// use relate::{plain_param_value, Value};
///
/// let map = serde_json::json!({"__type": "point", "x": 1});
/// assert!(matches!(plain_param_value(&map).unwrap(), Value::Map(_)));
/// ```
pub fn plain_param_value(value: &serde_json::Value) -> Result<Value, String> {
    try_json_to_param_value(value)
        .map(|cypher| cypher_to_value(&cypher))
        .map_err(|e| e.to_string())
}

/// The per-entry walk both parameter folds share: `decode` turns one JSON
/// value into an engine value, then the entry gets the `parameter <name>:
/// <error>` prefix and ADR-0462's depth check (every JSON parameter entry —
/// HTTP plain/typed, MCP, FFI, Rust API — passes one of the two folds, so
/// this covers them all; Bolt and Python reject deeper nesting at their own
/// 128 limits first). [`params_from_map`] passes the plain fold's decoder; a
/// dialect whose values cannot ride JSON — the HTTP typed fold, whose
/// non-finite `Float` has no JSON number — passes its own.
///
/// ```
/// use relate::{params_from_map_with, params_from_map, Value};
///
/// let map = serde_json::json!({"n": 1.0});
/// let params = params_from_map(map.as_object().unwrap()).unwrap();
/// assert_eq!(params["n"], Value::Float(1.0));
/// // A custom decoder is an ordinary closure over one JSON value.
/// let doubled = params_from_map_with(map.as_object().unwrap(), |v| {
///     v.as_f64().map(|f| Value::Float(f * 2.0)).ok_or_else(|| "not a float".to_string())
/// })
/// .unwrap();
/// assert_eq!(doubled["n"], Value::Float(2.0));
/// ```
pub fn params_from_map_with(
    map: &serde_json::Map<String, serde_json::Value>,
    decode: impl Fn(&serde_json::Value) -> Result<Value, String>,
) -> Result<BTreeMap<String, Value>, String> {
    map.iter()
        .map(|(k, v)| {
            let value = decode(v).map_err(|e| format!("parameter {k}: {e}"))?;
            value
                .check_depth()
                .map_err(|e| format!("parameter {k}: {e}"))?;
            Ok((k.clone(), value))
        })
        .collect()
}

/// Run one statement and return its wire envelope: its result, or an error
/// envelope for an engine error or parameters that do not decode.
/// `params_json` is decoded by [`params_from_json`]; `None` or blank means
/// none. The WASM `execute` is this function.
///
/// ```
/// use relate::{execute_wire, Database};
///
/// let db = Database::open(":memory:")?;
/// let mut conn = db.connect()?;
/// let envelope = execute_wire(&mut conn, "RETURN $n AS n", Some(r#"{"n": 1.0}"#));
/// assert_eq!(envelope["rows"][0]["n"], 1.0);
/// assert!(execute_wire(&mut conn, "RETURN 1", Some("[1]"))["error"].is_string());
/// # Ok::<(), relate::Error>(())
/// ```
pub fn execute_wire(
    conn: &mut Connection,
    query: &str,
    params_json: Option<&str>,
) -> serde_json::Value {
    run_statement(conn, query, params_json, statement_envelope).unwrap_or_else(|refusal| refusal)
}

/// One statement's orchestration, shared by the value and text forms: decode
/// the parameters, run, and render the outcome with `render`. Parameters that
/// do not decode are the refusal envelope, as `Err`: nothing ran and the
/// caller renders it in its own form.
pub(super) fn run_statement<T>(
    conn: &mut Connection,
    query: &str,
    params_json: Option<&str>,
    render: impl FnOnce(Result<QueryResult, Error>) -> T,
) -> Result<T, serde_json::Value> {
    let params = optional_params(params_json)?;
    Ok(render(conn.query_with_params(query, params)))
}

/// Classify one statement without executing it (ADR-0773) and return its
/// wire envelope: the `EXPLAIN` run's result shape — the plan-derived
/// query type, the structured plan tree and the plan-time notifications —
/// over the statement **as sent**, so a syntax error echoes the caller's
/// own statement with the caret at the caller's own column. `params_json`
/// is decoded by [`params_from_json`] (`None` or blank means none), so the
/// plan is exactly the run's. The WASM `classify` is this function.
///
/// ```
/// use relate::{classify_wire, execute_wire, Database};
///
/// let db = Database::open(":memory:")?;
/// let mut conn = db.connect()?;
/// // A PROFILE-wrapped write classifies `w` and never executes.
/// let envelope = classify_wire(&mut conn, "PROFILE CREATE (n:Person)", None);
/// assert_eq!(envelope["queryType"], "w");
/// assert_eq!(envelope["writeRouted"], true);
/// assert!(envelope["plan"].is_object());
/// assert_eq!(execute_wire(&mut conn, "MATCH (n:Person) RETURN count(n) AS c", None)["rows"][0]["c"], 0);
/// // A dead write reports queryType `r` (ADR-0937) while staying writeRouted.
/// let dead = classify_wire(&mut conn, "MATCH (n) WHERE false CREATE (:Zed)", None);
/// assert_eq!(dead["queryType"], "r");
/// assert_eq!(dead["writeRouted"], true);
/// // A syntax error echoes the caller's own statement — no EXPLAIN wrap.
/// let envelope = classify_wire(&mut conn, "MATCH (n RETURN n", None);
/// let error = envelope["error"].as_str().unwrap();
/// assert!(error.contains("MATCH (n RETURN n") && !error.contains("EXPLAIN"));
/// # Ok::<(), relate::Error>(())
/// ```
pub fn classify_wire(
    conn: &mut Connection,
    query: &str,
    params_json: Option<&str>,
) -> serde_json::Value {
    let params = match optional_params(params_json) {
        Ok(params) => params,
        Err(envelope) => return envelope,
    };
    // The statement_envelope shape, extended with the two facts
    // classification exists to report: the plan-derived query type and the
    // conservative write-routing flag (ADR-0937; the envelope carries neither
    // on a plain run — a run's type is its outcome, not its gate).
    match conn.classify(query, params).and_then(|result| {
        let query_type = result.header.query_type.as_str();
        let write_routed = result.is_write_routed();
        query_result_to_wire(&result).map(|mut envelope| {
            let obj = envelope
                .as_object_mut()
                .expect("the canonical envelope is an object");
            obj.insert("queryType".into(), query_type.into());
            obj.insert("writeRouted".into(), write_routed.into());
            envelope
        })
    }) {
        Ok(envelope) => envelope,
        Err(e) => located_error_envelope(&e),
    }
}

/// The error envelope of an engine error: the message, plus `line`, `column`
/// and `offset` when the error is located (ADR-0824) — absent, never null,
/// otherwise.
fn located_error_envelope(e: &Error) -> serde_json::Value {
    let mut envelope = wire::error_envelope(&e.to_string());
    if let Some(p) = e.position() {
        let object = envelope
            .as_object_mut()
            .expect("the error envelope is an object");
        object.insert("line".into(), p.line.into());
        object.insert("column".into(), p.column.into());
        object.insert("offset".into(), p.offset.into());
    }
    envelope
}

/// The one reading of "optional JSON text, `None` or blank means none" —
/// parameters and per-call options both decode through it.
pub(crate) fn non_blank(text: Option<&str>) -> Option<&str> {
    text.filter(|t| !t.trim().is_empty())
}

/// Parameters from optional JSON text (`None` or blank means none), or the
/// error envelope for text that does not decode.
fn optional_params(
    params_json: Option<&str>,
) -> Result<BTreeMap<String, Value>, serde_json::Value> {
    match non_blank(params_json) {
        None => Ok(BTreeMap::new()),
        Some(text) => params_from_json(text).map_err(|message| wire::error_envelope(&message)),
    }
}

/// A statement's wire envelope: its result, or an error envelope. A plan
/// past the plan-wire budget (ADR-0628) lands in the error-envelope arm —
/// its text states the scope: the statement itself executed; only its
/// plan document is refused.
fn statement_envelope(result: Result<QueryResult, Error>) -> serde_json::Value {
    statement_envelope_outcome(result).0
}

/// [`statement_envelope`] and whether the envelope is an error (the
/// statement failed, or its plan was refused): the one definition of "the
/// run stops here" for a script, in both forms.
fn statement_envelope_outcome(result: Result<QueryResult, Error>) -> (serde_json::Value, bool) {
    match result.and_then(|result| query_result_to_wire(&result)) {
        Ok(envelope) => (envelope, false),
        Err(e) => (located_error_envelope(&e), true),
    }
}

/// Run a script of one or more statements and return one wire envelope per
/// statement run, in order.
///
/// Statements come from `relate_splitter::split_executable_statements`,
/// so comment-only pieces are skipped. Each runs with the same parameters
/// (`params_json`, decoded by [`params_from_json`]; `None` or blank means
/// none) and commits on its own. The run stops after the first envelope with
/// an error, so the statements before it stay applied. A blank or
/// comment-only script returns no envelopes; parameters that do not decode
/// return one error envelope and run nothing.
///
/// ```
/// use relate::{run_script_wire, Database};
///
/// let db = Database::open(":memory:")?;
/// let mut conn = db.connect()?;
/// let envelopes = run_script_wire(
///     &mut conn,
///     "CREATE (:City {name: $name}); // a note\nMATCH (c:City) RETURN c.name AS name",
///     Some(r#"{"name": "Oslo"}"#),
/// );
/// assert_eq!(envelopes.len(), 2);
/// assert_eq!(envelopes[1]["rows"][0]["name"], "Oslo");
/// # Ok::<(), relate::Error>(())
/// ```
pub fn run_script_wire(
    conn: &mut Connection,
    script: &str,
    params_json: Option<&str>,
) -> Vec<serde_json::Value> {
    run_script(conn, script, params_json, statement_envelope_outcome)
        .unwrap_or_else(|refusal| vec![refusal])
}

/// A script's orchestration, shared by the value and text forms: the
/// statements in order, each rendered with `render` (its output and whether
/// the run stops after it), the run stopping after the first statement that
/// fails. Parameters that do not decode are the refusal envelope, as `Err`:
/// nothing ran.
pub(super) fn run_script<T>(
    conn: &mut Connection,
    script: &str,
    params_json: Option<&str>,
    mut render: impl FnMut(Result<QueryResult, Error>) -> (T, bool),
) -> Result<Vec<T>, serde_json::Value> {
    let params = optional_params(params_json)?;
    let mut envelopes = Vec::new();
    for statement in relate_splitter::split_executable_statements(script) {
        let (envelope, stop) = render(conn.query_with_params(&statement, params.clone()));
        envelopes.push(envelope);
        if stop {
            break;
        }
    }
    Ok(envelopes)
}

/// The wire `rows` of `result`: one JSON object per row, keyed by column
/// name, exactly the member [`query_result_to_wire`] places in its envelope.
/// The one projection a surface that renders the rows itself (the CLI's MCP
/// tool mount) calls, so no surface re-spells the positional-row →
/// named-row → wire-row chain.
///
/// # Examples
///
/// ```
/// use relate::{query_result_wire_rows, Database};
///
/// let db = Database::open(":memory:")?;
/// let mut conn = db.connect()?;
/// let result = conn.query("RETURN 1 AS n")?;
/// let rows = query_result_wire_rows(&result);
/// assert_eq!(rows.len(), 1);
/// assert_eq!(rows[0]["n"], 1);
/// # Ok::<(), relate::Error>(())
/// ```
pub fn query_result_wire_rows(result: &QueryResult) -> Vec<serde_json::Value> {
    let rows = query_result_to_cypher_rows(result);
    relate_model::wire::rows_for_result(&result.header.columns, &rows)
}

/// Canonical JSON envelope shared by the C ABI language bindings.
///
/// The envelope carries the ADR-0224 `columnTypes` beside `columns`, fed
/// from the engine-stamped [`QueryResult::header`]`, and the ADR-0491
/// per-phase timing split (`parse_ms`/`plan_ms`/`execute_ms`) beside
/// `elapsed_ms`, fed from the header's phase timing through the
/// `QueryResult` phase accessors.
pub fn query_result_to_wire(result: &QueryResult) -> crate::Result<serde_json::Value> {
    let wire_rows = query_result_wire_rows(result);
    Ok(relate_model::wire::response_envelope(
        envelope_head(result)?.with_rows(wire_rows),
    ))
}

/// The members of `result`'s canonical envelope other than its rows: the
/// one assembly both the value form ([`query_result_to_wire`]) and the text
/// form's stream render from, so a new member is added once.
///
/// The structured plan document (LABS-418, ADR-0381) rides the envelope as
/// `plan` — null on a plain run — so a wire consumer (the WASM surface, any
/// C-ABI envelope reader) gets the plan beside the metadata. The canonical
/// builder owns the key. A plan past the plan-wire budget (ADR-0628) fails
/// the whole envelope with the typed refusal: the error text states the
/// scope — the statement itself executed; only its plan document is refused.
pub(super) fn envelope_head(
    result: &QueryResult,
) -> crate::Result<relate_model::wire::StreamedResponseEnvelope<'_>> {
    Ok(relate_model::wire::StreamedResponseEnvelope {
        columns: &result.header.columns,
        column_types: &result.header.column_types,
        stats: relate_model::wire::stats_to_wire_json(&query_stats_to_wire(&result.stats)),
        notifications: result.notifications(),
        timings: timing_stamp_ms(result),
        plan: plan_wire_json(result)?,
    })
}

/// The statement's timing stamp for the canonical wire envelope (ADR-0491,
/// extended by LABS-1120): the ADR-0221 wall-clock total together with its
/// always-on PARSE / PLAN / EXECUTE split, the fine sub-split, and the
/// plan-cache outcome, each re-sourced through the one Duration→ms
/// conversion behind its `QueryResult` accessor — never a second conversion
/// site. The one projection every envelope-building surface calls (the wire
/// envelope here, the MCP tool result, the CLI and HTTP timing blocks): a
/// surface must not hand-spell the `TimingStampMs` literal, or the
/// re-sourcing policy drifts per surface.
pub fn timing_stamp_ms(result: &QueryResult) -> relate_model::wire::TimingStampMs {
    relate_model::wire::TimingStampMs {
        elapsed_ms: result.elapsed_ms(),
        parse_ms: result.parse_ms(),
        plan_ms: result.plan_ms(),
        execute_ms: result.execute_ms(),
        lex_parse_ms: result.lex_parse_ms(),
        rewrite_ms: result.rewrite_ms(),
        lower_ms: result.lower_ms(),
        result_generation_ms: result.result_generation_ms(),
        plan_cache: result.plan_cache().as_str(),
    }
}

/// The statement's structured plan document (`relate.plan/v1`,
/// LABS-418/ADR-0381) as a JSON value, or `None` when the statement carried
/// no plan. The one projection the surfaces hand out: the model's
/// [`relate_model::wire::plan_document`] over the engine's plan root,
/// with the result's remedy-bearing notifications joined per operator.
///
/// # Errors
///
/// A plan nesting past [`crate::MAX_PLAN_WIRE_DEPTH`] container levels —
/// ADR-0628's stack-safe budget — fails with the typed capacity refusal
/// whose text states the scope: the statement itself executed; only its
/// plan document is refused.
pub fn plan_wire_json(result: &QueryResult) -> crate::Result<Option<serde_json::Value>> {
    let Some(root) = result.plan_root() else {
        return Ok(None);
    };
    // The budget fires BEFORE the recursive producer build (the security
    // round's closure): the probe walks the typed tree iteratively, so a
    // past-budget plan refuses here — the typed error, its text stating
    // the scope — without `to_value` ever building the engine `Value`
    // tree on the caller's thread.
    root.ensure_plan_wire_budget()?;
    Ok(Some(relate_model::wire::plan_document(
        &plan_value_to_cypher(&root.to_value())?,
        root.statement_echo_opt(),
        result.notifications(),
    )))
}

/// The machine kind of an engine-internal failure (ADR-0745) — the one
/// spelling, published for the boundaries that fail without an engine
/// error to classify: the C ABI's boundary failures (a null or poisoned
/// handle, a refused argument, a caught panic) carry it in the error
/// shape's `kind` field, the same string the table below gives an
/// `Error::Internal`.
pub const INTERNAL_ERROR_KIND: &str = "InternalError";

/// Stable error metadata for Python's DB-API exception adapter.
///
/// The typed variants classify in the match below — the class travels as
/// data, never as rendered text to scan back. The one surviving message
/// scan resolves the still-stringly-typed constraint classes
/// (requires-properties, property-type, label-presence), which the executor
/// nests as `Name:` tokens inside outer messages, through the one canonical
/// scan (`relate_error::nested_error_class` — the same helper the
/// engine's classification reads, ADR-0502 §2); it scans the stringly
/// payload only, so a string that merely resembles a typed class's token no
/// longer adopts that class.
///
/// The `(kind, tck_class)` vocabulary is the bindings' presentation of an
/// error (the names Python maps onto the DB-API exception tree), kept here
/// as a consumer-side derivation per ADR-0502 §2: it is provably not a
/// function of the engine's `ErrorInfo` — a `Capacity` refusal and a
/// non-retryable `ResourceLimit` carry the same Neo4j code, GQLSTATUS,
/// stage and retryable verdict, yet the bindings name them differently
/// (`MemoryLimitExceeded` vs `ResourceLimitExceeded`). The classification
/// facts themselves are `relate_error::error_info`'s alone. The C ABI's
/// error shape carries this table's kind as its `kind` field (ADR-0745).
pub fn binding_error_metadata(error: &Error) -> (&'static str, &'static str) {
    // A located error presents as the error it wraps (ADR-0800): peeled
    // once here, so no arm below sees the wrapper.
    match error.unlocated() {
        Error::Located { .. } => unreachable!("unlocated() peels every Located"),
        Error::UniquenessViolation { .. } => (
            "ConstraintVerificationFailed",
            "ConstraintVerificationFailed",
        ),
        // A folder codec's refusal by its kind (ADR-0837): an
        // inexpressible write is a constraint failure, an unreadable file
        // the store's own refusal.
        Error::CodecRefused { error, .. } => match error.kind {
            relate_model::folder_codec::CodecErrorKind::Unsupported => {
                ("CodecRefused", "ConstraintVerificationFailed")
            }
            relate_model::folder_codec::CodecErrorKind::Malformed => {
                ("CodecRefused", "SemanticError")
            }
        },
        // The Type family — the plain detail variants, the typed
        // token-carrying ones and the temporal truncation unit-vs-kind
        // condition (live reports all as `TypeError`) — is one class.
        Error::Type(_)
        | Error::InvalidArgumentType(_)
        | Error::TypeError(_)
        | Error::TruncationUnit { .. }
        | Error::VectorDimensionMismatch { .. } => ("TypeError", "TypeError"),
        // ADR-0489: the DDL option/index-config argument rejections carry
        // Neo4j's `ArgumentError` class (its `Neo.ClientError.General.
        // InvalidArguments`). The run-time argument rejections carry the
        // same class under its `Statement.ArgumentError` code, so the
        // bindings' class name is one for both.
        Error::ArgumentError(_) | Error::ArgumentValue { .. } => ("ArgumentError", "ArgumentError"),
        Error::ParameterMissing(_) => ("ParameterMissing", "ParameterMissing"),
        // The ADR-0307 typed variants keep the classes their legacy
        // renderings had: division/modulo by zero were `Type`, rounding was
        // a nameless `Execution` token, an unknown database the
        // `DatabaseNotFound:` CE token, cancellation a bare `Execution`.
        Error::Arithmetic(ArithmeticFailure::DivisionByZero | ArithmeticFailure::ModuloByZero) => {
            ("TypeError", "TypeError")
        }
        Error::Arithmetic(ArithmeticFailure::RoundingNecessary) | Error::Cancelled => {
            ("SemanticError", "SemanticError")
        }
        // The statement deadline (ADR-0692) keeps the cancellation's TCK
        // class but names its own kind, so the DB-API surfaces can raise
        // their operational error for it.
        Error::TimedOut { .. } => ("StatementTimeout", "SemanticError"),
        Error::DatabaseNotFound { .. } => ("DatabaseNotFound", "DatabaseNotFound"),
        Error::Conflict => ("WriteConflict", "SemanticError"),
        // The capacity family — the graph cap, the expression cap and the
        // per-record WAL payload cap (ADR-0494) — is the one memory-limit
        // class.
        Error::Capacity { .. } => ("MemoryLimitExceeded", "ArgumentError"),
        Error::ResourceLimit { .. } => ("ResourceLimitExceeded", "ClientError"),
        Error::Storage(_) | Error::Io(_) | Error::Locked(_) | Error::CodecUnresolved(_) => {
            ("StorageError", "SemanticError")
        }
        // ADR-0890 decision 3: the two create-mode refusals carry their
        // own kinds so a consumer that reads the token can branch — the
        // class stays the storage family's `SemanticError`. The
        // exclusive-create refusal's kind moves here from `StorageError`
        // to `StoreAlreadyExists` (class and message text unchanged, a
        // decided user-visible change): clone, snapshot and restore raise
        // the same kind.
        Error::DestinationExists { .. } => ("StoreAlreadyExists", "SemanticError"),
        Error::StoreNotFound { .. } => ("StoreNotFound", "SemanticError"),
        Error::Internal(_) => (INTERNAL_ERROR_KIND, INTERNAL_ERROR_KIND),
        // The typed procedure-not-found (ADR-0138) carries the fine kind and
        // the `ProcedureError` TCK class live Neo4j reports for an
        // unregistered procedure (ADR-0565); its Bolt code is unchanged.
        Error::ProcedureNotFound { .. } => ("ProcedureNotFound", "ProcedureError"),
        // A registered call failing its own signature at runtime carries
        // live's `ProcedureCallFailed` kind and the `ProcedureError` TCK
        // class live reports for it (probed 2026-11-20 on 2026.10.1).
        Error::ProcedureCall(_) => ("ProcedureCallFailed", "ProcedureError"),
        // The typed creation condition (ADR-0116 §9) keeps the legacy
        // constraint-verification class every creation over violating data
        // has always reported; only its GQLSTATUS moves.
        Error::ConstraintCreationFailed { .. } => (
            "ConstraintVerificationFailed",
            "ConstraintVerificationFailed",
        ),
        // The typed wrong-kind index error keeps the class its stringly
        // `Execution("WrongIndexType: …")` rendering reported (ADR-0878).
        Error::WrongIndexType { .. } => ("SemanticError", "SemanticError"),
        Error::Syntax(s) => still_stringly_class(s, NestedErrorClass::SyntaxError),
        Error::Semantic(s) | Error::Execution(s) => {
            still_stringly_class(s, NestedErrorClass::SemanticError)
        }
    }
}

/// The bindings' class for a still-stringly variant: the payload's nested
/// class through the one canonical scan (ADR-0502 §2) — the same helper the
/// engine's `error_info` reads — falling back to the variant's own class. A
/// schema/DDL condition token carries no class of its own (`binding_class`
/// is `None`), so it keeps the variant fallback.
fn still_stringly_class(payload: &str, fallback: NestedErrorClass) -> (&'static str, &'static str) {
    let class = nested_error_class(payload)
        .and_then(NestedErrorClass::binding_class)
        .unwrap_or_else(|| fallback.as_str());
    (class, class)
}

mod text;

pub use text::{execute_wire_text, query_result_to_wire_text, run_script_wire_text};

#[cfg(test)]
mod tests;
