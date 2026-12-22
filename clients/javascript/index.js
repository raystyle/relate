"use strict";

const koffi = require("koffi");
const { lib } = require("./loader");
const {
  free_string,
  database_open,
  database_open_read_only,
  database_open_bytes,
  database_clone_from_bytes,
  database_close,
  connect_namespace,
  conn_set_namespace,
  conn_set_statement_timeout,
  conn_cancel_handle,
  cancel_handle_cancel,
  cancel_handle_free,
  conn_set_access_mode,
  conn_access_mode,
  disconnect,
  query_params,
  classify_params,
  result_is_error,
  result_error_json,
  result_bookmark,
  column_count,
  row_count,
  column_name,
  result_query_type,
  result_is_write_routed,
  result_namespace,
  result_stats,
  result_notifications,
  result_plan_json,
  result_elapsed_ms,
  result_parse_ms,
  result_plan_ms,
  result_execute_ms,
  destroy_result,
  checkpoint,
  conn_begin,
  conn_commit,
  conn_rollback,
  value_at,
} = require("./abi");
const { ResultGraph, collectGraphEntities } = require("./graph");
const createValueCodec = require("./values");
const {
  RelateError,
  abiViolation,
  clientRefusalError,
  ClosedError,
  SyncRefusalError,
  errorFromJson,
} = require("./errors");
const { decodeQueryType, decodeNamespace } = require("./metadata");
// RELATE_ACCESS_READ of the C ABI's relate_access_mode (ADR-0887).
const ACCESS_READ = 1;
// The two directions of the typed value channel (values.js): the walker
// decode for cells, the builder for parameters, one class vocabulary.
const {
  decodeValue, buildParams, paramsFree, isPlainParamsObject, requireWellFormed,
  CypherFloat, CypherDate, CypherTime, CypherLocalTime, CypherDateTime,
  CypherLocalDateTime, CypherDuration, CypherPoint, CypherVector, float,
} = createValueCodec(lib);

// --- The error channel (ADR-0502 §2) --------------------------------------
//
// One error shape travels with the call that failed: a statement failure
// rides the result handle, every other failure fills the call's trailing
// error_json out-param. No thread-local slot remains, so an async call on
// koffi's worker thread reports its own error to whoever reads its outputs.
// The shape's parsing and typed exception live in errors.js; this module
// owns the FFI half — reading and freeing the out-array element.

/// Copy and free a caller-owned error_json out-array element: koffi wrote
/// element 0 on failure. The error JSON is NUL-free JSON text, so the
/// NUL-terminated decode is exact here (cell strings are not — values.js
/// reads those by length). A NULL element after a failed status breaks the
/// ABI's contract (the failure was to fill it) — a violation naming the
/// call, never a fabricated error without classification (the Go client's
/// same rule).
function takeError(what, errOut) {
  const p = errOut[0];
  errOut[0] = null;
  if (p === null) {
    throw abiViolation(`${what} failed without an error detail`);
  }
  const json = koffi.decode(p, "char", -1);
  free_string(p);
  return errorFromJson(json);
}

/// A putter refusal during parameter binding: the same error shape through
/// the same takeError. The binder's client-side rejections (values.js
/// putValue's TypeErrors — an unsupported leaf, a cycle, a non-plain
/// object) throw before any putter runs; only the ABI's own refusals ride
/// this path.
function putterRefusal(errOut) {
  throw takeError("binding a parameter", errOut);
}

// --- Result materialization (ADR-0216 / ADR-0285) -------------------------

/// Read every result-owned value off the live C result handle — metadata
/// strings, stats and notifications JSON, the bookmark, columns, and every
/// cell through the typed value walker — into plain JS values. The ADR-0285
/// lifetime rule (all reads happen before destroy_result; koffi's `str`
/// return copies during marshalling) lives in the caller (readResult), so
/// no call site can reorder it away.
function materialize(result) {
  const queryType = decodeQueryType(result_query_type(result));
  const writeRouted = result_is_write_routed(result) !== 0;
  const namespace = decodeNamespace(result_namespace(result));
  const stats = JSON.parse(result_stats(result));
  // The always-present notification list (ADR-0363): `[]` on a plain run,
  // the engine-native objects on EXPLAIN and PROFILE.
  const notifications = JSON.parse(result_notifications(result));
  // The structured plan (LABS-418, ADR-0381): the relate.plan/v1
  // document, or null on a plain run (the accessor returns NULL then —
  // koffi marshals a NULL `str` as null).
  const planRaw = result_plan_json(result);
  const plan = planRaw === null ? null : JSON.parse(planRaw);
  // Engine-reported statement elapsed in wall-clock milliseconds
  // (ADR-0221) and its phase split (ADR-0491), read while the result
  // handle is alive.
  const elapsedMs = result_elapsed_ms(result);
  const parseMs = result_parse_ms(result);
  const planMs = result_plan_ms(result);
  const executeMs = result_execute_ms(result);
  // The auto-commit bookmark (ADR-0502 §7): result-owned, copied by koffi;
  // null when the statement committed nothing (a read, an EXPLAIN, a
  // statement inside an explicit transaction, an error result).
  const bookmark = result_bookmark(result);
  const cols = Number(column_count(result));
  const rowsN = Number(row_count(result));
  const columns = [];
  for (let i = 0; i < cols; i++) columns.push(column_name(result, i));
  const rows = [];
  for (let r = 0; r < rowsN; r++) {
    // Rows are objects keyed by column name (ADR-0216) — the JS/TS idiom.
    // Object.fromEntries defines properties instead of assigning them, so a
    // `__proto__` column alias cannot swap the row's prototype.
    const entries = [];
    for (let c = 0; c < cols; c++) {
      // The typed value walker (ADR-0502 §1): one decode per cell, no JSON
      // payload in between.
      entries.push([columns[c], decodeValue(value_at(result, r, c))]);
    }
    rows.push(Object.fromEntries(entries));
  }
  return {
    columns,
    rows,
    bookmark,
    stats,
    notifications,
    plan,
    queryType,
    writeRouted,
    namespace,
    elapsedMs,
    parseMs,
    planMs,
    executeMs,
  };
}

/// One query result, start to finish: the error-result check (a statement
/// failure rides the result — RELATE_OK, not an error status), the
/// materialization, and the destroy — in that order, with the destroy in a
/// finally so a decode throw cannot leak the native handle.
function readResult(result) {
  try {
    if (result_is_error(result) === 1) {
      throw errorFromJson(result_error_json(result));
    }
    return materialize(result);
  } finally {
    destroy_result(result);
  }
}

/// Thrown by Result#single() on zero or more than one row, like the Neo4j
/// drivers' ResultNotSingleError.
class ResultNotSingleError extends Error {
  constructor(rowCount) {
    super(`expected exactly one row, got ${rowCount}`);
    this.name = "ResultNotSingleError";
    this.rowCount = rowCount;
  }
}

// --- Handle lifecycle (the ABI's ownership rules, ADR-0502) ----------------
//
// The ABI hands both handle types to the caller (docs/api/c/spec.md,
// Ownership rules): relate_database_close and relate_disconnect release
// them. The client mirrors the Go client's Close and the Java client's
// close — idempotent, every method on a closed handle refuses with
// ClosedError — and holds the same GC backstop its siblings do (Go's
// SetFinalizer, Python's __del__): a handle garbage-collected without
// close() is closed by the registry below, so a forgotten Database
// still releases its store. The registry is a safety net, never a
// release mechanism — close() is the deterministic path, and the one
// way a file store becomes reopenable in this process.

/// The closed-guard every method but close() itself opens with: a call
/// after close() refuses with ClosedError naming the handle kind
/// (close() is the idempotent no-op). The null handle is close()'s own
/// marker for "already freed" — a native NULL never reaches the FFI
/// from a closed handle.
function refuseIfClosed(handle, what) {
  if (handle === null) throw new ClosedError(`${what} is closed`);
}

/// One registry backs both handle types: the held value is the one free
/// call for the collected handle. close() unregisters before it frees,
/// so each native handle is freed exactly once — by close() when the
/// caller runs it, else by the registry once no reference to the
/// wrapper remains.
const finalizers = new FinalizationRegistry((free) => free());

/// The one idempotent release both close() methods run: refuse a second
/// call, null the handle (every method's closed-guard marker) before
/// the FFI call, unregister the finalizer, then free the captured
/// handle — the exactly-once ordering the registry's contract above
/// states, written once instead of once per handle type.
function releaseHandle(wrapper, free) {
  const handle = wrapper.handle;
  if (handle === null) return;
  wrapper.handle = null;
  finalizers.unregister(wrapper);
  free(handle);
}

/// The metadata of one executed statement, as the Neo4j driver's
/// ResultSummary: the 11 mutation `counters` (the bundle's `stats`), the
/// resolved `namespace` and `queryType` (ADR-0285), `elapsedMs` — the
/// engine-reported statement elapsed (ADR-0221) — its phase split
/// `parseMs`/`planMs`/`executeMs` (ADR-0491), the `notifications` list
/// (ADR-0363), the `plan` document (ADR-0381), and the auto-commit
/// `bookmark` (ADR-0502 §7). The constructor takes the same materialized
/// bundle Result receives, so statement metadata has one shape.
class ResultSummary {
  constructor({
    stats,
    namespace,
    queryType,
    writeRouted = false,
    elapsedMs,
    parseMs,
    planMs,
    executeMs,
    notifications,
    plan,
    bookmark,
  }) {
    this.counters = stats;
    this.namespace = namespace;
    this.queryType = queryType;
    this.writeRouted = writeRouted;
    this.elapsedMs = elapsedMs;
    this.parseMs = parseMs;
    this.planMs = planMs;
    this.executeMs = executeMs;
    this.notifications = notifications;
    this.plan = plan;
    this.bookmark = bookmark;
  }
}

/// One executed statement's result (ADR-0216): `columns`, `rows` (objects
/// keyed by column name), `stats` (the 11 mutation counters, snake_case),
/// `queryType` ("r"/"w"/"rw"/"s"), `namespace` (resolved, ADR-0285),
/// `notifications` (ADR-0363), `plan` (ADR-0381) and `bookmark`
/// (ADR-0502 §7). Rows are materialized at query time — there is no fetch
/// position. Cell values are the typed walker's JS representations
/// (ADR-0502 §1) — see docs/api/javascript/spec.md for the full table.
class Result {
  // One bundle in: the materialized result (columns, rows, bookmark, stats,
  // metadata, notifications, engine-reported elapsedMs). The summary is the
  // single source of the statement metadata and is built from that same
  // bundle; the accessors delegate to it (the Python side's F-4-5 lesson).
  constructor(metadata) {
    this.columns = metadata.columns;
    this.rows = metadata.rows;
    this._summary = new ResultSummary(metadata);
  }

  get stats() {
    return this._summary.counters;
  }

  get queryType() {
    return this._summary.queryType;
  }

  get writeRouted() {
    return this._summary.writeRouted;
  }

  get namespace() {
    return this._summary.namespace;
  }

  /// The statement's auto-commit bookmark ("relate:<n>", ADR-0502 §7),
  /// or null when it committed nothing — a read, an EXPLAIN, a statement
  /// inside an explicit transaction (that commit's return value is the
  /// bookmark), or an error result.
  get bookmark() {
    return this._summary.bookmark;
  }

  /// The statement's query notifications (ADR-0363) as plain objects in the
  /// engine-native shape: `code`, `gql_status`, `severity`, `category`,
  /// `title`, `description`, `remedy`, plus `operator_id` on operator-scoped
  /// kinds. Empty on a plain run.
  get notifications() {
    return this._summary.notifications;
  }

  /// The statement's structured plan (LABS-418, ADR-0381): a
  /// `relate.plan/v1` document, or null on a plain run. Each node's
  /// `warnings` carry the engine's remedy-bearing notifications (ADR-0363)
  /// joined by operator id, so the diagnosis and its remedy ride together.
  get plan() {
    return this._summary.plan;
  }

  /// The one row of a single-row result; throws ResultNotSingleError on
  /// zero or more than one (the Neo4j drivers' Result.single()).
  single() {
    if (this.rows.length === 1) return this.rows[0];
    throw new ResultNotSingleError(this.rows.length);
  }

  /// The statement's ResultSummary. Idempotent; rows stay accessible
  /// (they are already materialized, so unlike the network drivers there
  /// is nothing to discard).
  consume() {
    return this._summary;
  }

  /// The result's unique graph entities — every node, relationship and
  /// path the rows carry, nested values walked — as a ResultGraph.
  /// A result with no graph entities yields an empty ResultGraph.
  graph() {
    return collectGraphEntities(this.rows);
  }
}

/// The bundle-bytes argument rule (ADR-0835), one spelling for both
/// grammars: the buffer is a Uint8Array — a Buffer is one, a plain
/// ArrayBuffer is not — so the byte length that crosses with the pointer
/// is its own byteLength and the ABI's trusted-length contract holds by
/// construction. Anything else is a caller bug refused with the params
/// builder's TypeError convention, never a koffi marshalling guess.
function requireBundleBytes(op, bytes) {
  if (!(bytes instanceof Uint8Array)) {
    throw new TypeError(`${op} takes a Uint8Array (the .rl bundle's bytes)`);
  }
}

/// The one namespace-name crossing: `String(v)` gated for well-formed
/// UTF-16 like every string the client hands the engine. connect's
/// argument is optional — its null crosses as the ABI's NULL (the
/// "neo4j" default), a ternary at connect's own call site — while
/// setNamespace's is required and always crosses as its string
/// spelling, so only connect takes the null arm.
function namespaceName(v) {
  const name = String(v);
  requireWellFormed(name, "the namespace name");
  return name;
}

/// The optional identifier crossing (the database URI, a clone
/// destination): null/undefined crosses as the ABI's NULL — the
/// boundary's own "null pointer" refusal bundle_bytes_test.js pins for
/// a destination — and any other value passes the one string gate. A
/// namespace is not this crossing: its NULL is the engine's "neo4j"
/// default and its value crosses through namespaceName's String()
/// coercion, so connect's null arm stays its own ternary.
function requireOptionalWellFormed(s, what) {
  if (s != null) requireWellFormed(s, what);
}

class Database {
  constructor(handle) {
    this.handle = handle;
    finalizers.register(this, () => database_close(handle), this);
  }
  // open(uri, { readOnly: true }) loads once and refuses writes (ADR-0136).
  // Omitting the options keeps the writable open.
  static open(uri, options) {
    requireOptionalWellFormed(uri, "the database URI");
    const out = [null];
    const err = [null];
    const openFn = options && options.readOnly ? database_open_read_only : database_open;
    if (openFn(uri, out, err) !== 0) throw takeError("database_open", err);
    return new Database(out[0]);
  }
  // openBytes(bytes) — the ephemeral bundle-bytes grammar (ADR-0835): the
  // exact contents of a .rl bundle (a download, an attachment, an
  // in-process buffer) opened as a read-only view with no host file, no
  // lock and no filesystem touch on the source side. The snapshot loads,
  // any in-bundle WAL past the checkpoint replays, and the bytes are
  // released once the load completes — the handle keeps nothing of the
  // buffer. Writes and checkpoints refuse exactly like
  // open(uri, { readOnly: true }); the writable form of the same bytes is
  // cloneFromBytes below.
  static openBytes(bytes) {
    requireBundleBytes("openBytes", bytes);
    const out = [null];
    const err = [null];
    if (database_open_bytes(bytes, bytes.byteLength, out, err) !== 0) {
      throw takeError("database_open_bytes", err);
    }
    return new Database(out[0]);
  }
  // cloneFromBytes(bytes, dest) — the durable-target bundle-bytes grammar
  // (ADR-0835): the same bytes openBytes reads, published into a new
  // store at dest by the engine's clone machinery. dest follows the
  // suffix rule of every store destination (.rl — or the legacy .cl — a
  // single-file bundle, anything else a Native directory) and must not
  // already exist; a failure after it is created removes it, and a
  // refused source never creates it. The clone is a writable store —
  // open(dest) afterwards; this call returns no handle.
  static cloneFromBytes(bytes, dest) {
    requireBundleBytes("cloneFromBytes", bytes);
    requireOptionalWellFormed(dest, "the clone destination");
    const err = [null];
    if (database_clone_from_bytes(bytes, bytes.byteLength, dest, err) !== 0) {
      throw takeError("database_clone_from_bytes", err);
    }
  }
  // connect(namespace?) — namespace is "neo4j" (default) or "system",
  // matched case-insensitively (ADR-0117). Omitting it
  // is equivalent to connect("neo4j"): a null name reaches the ABI as NULL,
  // which relate_connect_namespace treats as "neo4j" (ADR-0220).
  connect(namespace) {
    refuseIfClosed(this.handle, "database");
    const out = [null];
    const err = [null];
    const rc = connect_namespace(
      this.handle,
      namespace == null ? null : namespaceName(namespace),
      out,
      err
    );
    if (rc !== 0) throw takeError("connect_namespace", err);
    const conn = out[0];
    // The connection's cancel handle (ADR-0906), taken once at connect.
    const cancelOut = [null];
    if (conn_cancel_handle(conn, cancelOut, err) !== 0) {
      disconnect(conn);
      throw takeError("conn_cancel_handle", err);
    }
    return new Connection(conn, cancelOut[0]);
  }
  checkpoint() {
    refuseIfClosed(this.handle, "database");
    const err = [null];
    if (checkpoint(this.handle, err) !== 0) throw takeError("checkpoint", err);
  }
  // close() frees the database handle: idempotent, and the one way a
  // file store becomes reopenable in this process (the engine's
  // shutdown checkpoints a writable store and releases the writer
  // lease). Connections hold the engine, so a live connection outlives
  // this close and the store releases when the last one disconnects —
  // close connections first for a prompt release. Every method but
  // close() itself on a closed database refuses with ClosedError.
  close() {
    releaseHandle(this, database_close);
  }
}

// --- Query argument handling (incl. tagged templates, ADR-0222) ----------

/// Lower a tagged-template call site to {text, params}: each interpolated
/// value becomes an auto-named $p0, $p1, … parameter, so values never enter
/// the statement text — injection-safe by construction. The same primitive
/// value (SameValueZero, Map-keyed) interpolated twice maps to one
/// parameter; objects dedup by identity. Unsupported values reject when the
/// params builder walks them (values.js), naming the interpolation.
function buildTemplate(strings, values) {
  const params = {};
  const seen = new Map(); // value (primitives) / identity (objects) -> name
  let text = strings[0];
  for (let i = 0; i < values.length; i++) {
    const v = values[i];
    let name;
    if (seen.has(v)) {
      name = seen.get(v);
    } else {
      name = `p${seen.size}`;
      seen.set(v, name);
      params[name] = v;
    }
    text += `$${name}${strings[i + 1]}`;
  }
  return { text, params };
}

/// Validate the two call shapes — the string form query(cypher, params?)
/// and the tagged-template form (ADR-0222) — down to one total
/// {text, params} record (params is always an object), so query() itself
/// is one linear path. The deep value policy is the params builder's
/// (values.js putValue): binding is validation. The text is a string
/// crossing the ABI like any other, so one gate before the single return
/// covers both shapes (values.js requireWellFormed).
function resolveQueryArgs(cypher, rest) {
  let built;
  if (typeof cypher === "string") {
    if (rest.length > 1) {
      throw new TypeError("query takes (cypher, params?) — extra arguments");
    }
    const params = rest[0] ?? {};
    if (!isPlainParamsObject(params)) {
      throw new TypeError("query params must be a plain object");
    }
    built = { text: cypher, params };
  } else if (Array.isArray(cypher) && Array.isArray(cypher.raw)) {
    built = buildTemplate(cypher, rest);
  } else {
    throw new TypeError("query expects a Cypher string or a tagged template");
  }
  requireWellFormed(built.text, "the query text");
  return built;
}

/// The one finish for a query call, both forms: the status check (a
/// connection failure throws through the error out-array) and the result
/// materialization (a statement failure throws from readResult, riding
/// the result handle) — the sync path returns it, the async callback
/// settles through it.
function queryResult(out, err, rc) {
  if (rc !== 0) throw takeError("query", err);
  return new Result(readResult(out[0]));
}

/// One call at a time per connection — the ABI's connection contract. The
/// async form runs on koffi's worker thread while the event loop continues,
/// so overlapping awaits on one connection are chained through this queue;
/// the walker decode stays inside the queued task (it is synchronous and
/// cheap). The executor is also the one owner of the async state: a task
/// counts as in flight from its start until its promise settles — exactly
/// the window its FFI call is on koffi's worker thread — and `busy()`
/// reports it, so the sync-call guard reads the same state the queue
/// serializes on instead of a hand-maintained counter beside it.
class SerialExecutor {
  #tail = Promise.resolve();
  #inFlight = 0;
  run(task) {
    // #tail only ever holds a caught promise (or the resolved seed), so
    // one fulfill arm is the whole queue — there is no rejection to route
    // around.
    const next = this.#tail.then(() => this.#tracked(task));
    this.#tail = next.catch(() => {});
    return next;
  }

  /// True while a task is between its start and its promise settling.
  busy() {
    return this.#inFlight > 0;
  }

  /// Run one task with the in-flight window counted: increment at the
  /// start, decrement when the task's promise settles (or it throws
  /// synchronously) — so a dispatch that fails before its callback ever
  /// fires cannot leak the window.
  #tracked(task) {
    this.#inFlight++;
    let result;
    try {
      result = task();
    } catch (e) {
      this.#inFlight--;
      throw e;
    }
    return Promise.resolve(result).finally(() => {
      this.#inFlight--;
    });
  }
}

class Connection {
  constructor(handle, cancelHandle) {
    this.handle = handle;
    // The cancel handle (ADR-0906) outlives no close(): cancel() reaches
    // the native handle only while it is non-null, and close() frees it
    // before the disconnect. JS is single-threaded and close() refuses
    // while an async query is in flight, so no lock is needed.
    this.cancelHandle = cancelHandle;
    // The readOnly scopes open on this connection (ADR-0887): the mode is
    // connection-wide, so overlapping scopes share one arm.
    this._readDepth = 0;
    this._readPrevious = 0;
    // The one async-state owner: the serial executor. Its queue serializes
    // async calls against each other, and its busy() covers the one
    // overlap the queue cannot see — a synchronous call running on the
    // main thread while a queued async call's FFI call is still on
    // koffi's worker thread.
    const serial = new SerialExecutor();
    this._serial = serial;
    // The finalizer's held closure retains the serial executor, never
    // `this` (the registry must not root the wrapper): while an async
    // task is queued or in flight the executor's chain roots this
    // connection, so the registry cannot fire under koffi's worker
    // thread — the fire-and-forget case, a promise its caller dropped,
    // is exactly when it otherwise would (a use-after-free the security
    // round caught). Idle, the chain is the resolved seed and the
    // connection is collectable.
    finalizers.register(
      this,
      () => {
        void serial; // the retention itself — see the comment above
        cancel_handle_free(cancelHandle);
        disconnect(handle);
      },
      this
    );
  }

  /// The one async-overlap policy for every synchronous FFI call on this
  /// connection: refuse definedly, not a silent contract break — one call
  /// at a time is the ABI's connection contract, and the in-flight async
  /// call owns the connection right now. SyncRefusalError (errors.js) is
  /// this refusal's own type — a RelateError built without the ABI's
  /// error shape, caught with instanceof like ClosedError.
  _refuseWhileAsyncInFlight(op) {
    if (this._serial.busy()) {
      throw new SyncRefusalError(
        `a synchronous ${op} cannot start while an async query is in flight on this connection`
      );
    }
  }

  /// The one guard prologue every synchronous method opens with, in the
  /// one order: the closed-handle refusal, then the in-flight refusal,
  /// then the method's own argument validation — so which refusal a
  /// misused call gets never depends on the method. The async path
  /// guards the closed handle only (queryAsync above); close() keeps
  /// its own shape — the in-flight refusal in front of the idempotent
  /// release, never a closed-handle throw on a second close.
  _refuseSync(op) {
    refuseIfClosed(this.handle, "connection");
    this._refuseWhileAsyncInFlight(op);
  }

  // query(cypher, params?) — the documented primary form — or the
  // tagged-template form (ADR-0222): conn.query`MATCH (p {name: ${name}})
  // RETURN p`. The tag lowers to the params path before the C ABI boundary.
  query(cypher, ...rest) {
    return this._dispatchSync("query", query_params, cypher, rest);
  }

  // classify(cypher, params?) — the two query() call shapes (ADR-0773):
  // the statement planned as sent, never executed, answered with the
  // EXPLAIN run's result (queryType, plan, notifications; no rows). A
  // caller-typed PROFILE classifies as the statement it wraps and never
  // runs; a syntax error throws the same text query() reports for it.
  classify(cypher, ...rest) {
    return this._dispatchSync("classify", classify_params, cypher, rest);
  }

  /// The one sync statement dispatch (query and classify): the guard
  /// prologue and the argument resolution, then the crossing — the ABI's
  /// two statement entry points share their exact signature.
  _dispatchSync(op, entry, cypher, rest) {
    this._refuseSync(op);
    const { text, params } = resolveQueryArgs(cypher, rest);
    return this._callSync(entry, text, params);
  }

  /// The Promise-returning form of query (same two call shapes). The call
  /// runs on koffi's worker thread; the statement error rides the result
  /// handle and a connection failure the error out-array, so both come back
  /// with the callback and reject the promise — the v1 thread-local error
  /// slot lost exactly these. Overlapping calls on one connection are
  /// serialized (one call at a time is the ABI's connection contract).
  queryAsync(cypher, ...rest) {
    return this._dispatchAsync(query_params, cypher, rest);
  }

  /// The Promise-returning form of classify (same two call shapes), with
  /// queryAsync's channel and serialization contract.
  classifyAsync(cypher, ...rest) {
    return this._dispatchAsync(classify_params, cypher, rest);
  }

  /// The one async statement dispatch (query and classify): the
  /// closed-handle refusal only — an async call overlapping an in-flight
  /// one queues through the serial executor, exactly what it exists for,
  /// and never takes the sync-call refusal. The argument resolution and
  /// the queue submission run inside one try, so the resolution's errors
  /// reject the promise like the queued task's own (the builder's value
  /// refusals) — SerialExecutor.run only chains onto the tail, so it
  /// cannot throw synchronously — never a synchronous throw out of an
  /// async method.
  _dispatchAsync(entry, cypher, rest) {
    refuseIfClosed(this.handle, "connection");
    try {
      const { text, params } = resolveQueryArgs(cypher, rest);
      return this._serial.run(() => this._callAsync(entry, text, params));
    } catch (e) {
      return Promise.reject(e);
    }
  }

  /// The one sync statement crossing (query and classify): bind, cross,
  /// free the builder either way, finish through the one queryResult.
  _callSync(entry, text, params) {
    const root = buildParams(params, putterRefusal);
    const out = [null];
    const err = [null];
    let rc;
    try {
      rc = entry(this.handle, text, root, out, err);
    } finally {
      // The builder was read, not consumed; either way it is done now.
      // paramsFree takes the null no-params root too.
      paramsFree(root);
    }
    return queryResult(out, err, rc);
  }

  /// The one async statement crossing (query and classify): the queue may
  /// start this task after close() freed the handle — close refuses only
  /// while a task is in flight, so a task still waiting in the queue at
  /// close time starts here against a null handle. Refuse with the same
  /// ClosedError instead of handing the engine a NULL.
  _callAsync(entry, text, params) {
    refuseIfClosed(this.handle, "connection");
    // Fresh out-arrays per call: sharing them between concurrent calls races.
    const out = [null];
    const err = [null];
    const root = buildParams(params, putterRefusal);
    // One finalizer owns the builder's lifetime — the same policy as
    // _callSync's finally: the promise settles either when the callback
    // fires (the call has returned; the builder is done being read) or
    // when the dispatch itself throws (the call never started), and both
    // free here.
    return new Promise((resolve, reject) => {
      entry.async(this.handle, text, root, out, err, (callError, rc) => {
        // The in-flight window is the executor's (#tracked in SerialExecutor):
        // it closes when this callback settles the promise.
        try {
          if (callError) return reject(callError);
          // The walker decode inside queryResult is synchronous and cheap;
          // run it here, on the main thread, inside the queued task.
          resolve(queryResult(out, err, rc));
        } catch (e) {
          reject(e);
        }
      });
    }).finally(() => paramsFree(root));
  }

  begin() {
    this._refuseSync("begin");
    const err = [null];
    if (conn_begin(this.handle, err) !== 0) throw takeError("begin", err);
  }

  /// Commit the explicit transaction. Returns its bookmark
  /// ("relate:<n>", the engine's commit sequence — ADR-0502 §7), or
  /// null when the transaction committed nothing (no write ran, or every
  /// write was a no-op): no bookmark is fabricated. A failed commit throws
  /// RelateError through the same status/error channel as every other
  /// call (ADR-0510) — the status alone tells a failure from an empty
  /// commit, so a failure never masquerades as null (a retryable one
  /// belongs in the caller's retry loop).
  commit() {
    this._refuseSync("commit");
    const bm = [null];
    const err = [null];
    if (conn_commit(this.handle, bm, err) !== 0) throw takeError("commit", err);
    // RELATE_OK with a NULL bookmark: the transaction committed nothing.
    if (bm[0] === null) return null;
    const bookmark = koffi.decode(bm[0], "char", -1);
    free_string(bm[0]);
    return bookmark;
  }

  rollback() {
    this._refuseSync("rollback");
    const err = [null];
    if (conn_rollback(this.handle, err) !== 0) throw takeError("rollback", err);
  }

  // setNamespace(name) — change the session namespace between transactions
  // (ADR-0117). Case-insensitive; rejects while an explicit transaction is
  // open.
  setNamespace(name) {
    this._refuseSync("setNamespace");
    const err = [null];
    if (conn_set_namespace(this.handle, namespaceName(name), err) !== 0) {
      throw takeError("conn_set_namespace", err);
    }
  }

  // setStatementTimeout(milliseconds) — bound each following statement on
  // this connection (ADR-0692). A statement still running past it is
  // cancelled and its query() throws a RelateError whose code is
  // Neo.ClientError.Transaction.TransactionTimedOutClientConfiguration; the
  // connection stays usable. 0 clears the bound (the default: none).
  setStatementTimeout(milliseconds) {
    this._refuseSync("setStatementTimeout");
    if (!Number.isSafeInteger(milliseconds) || milliseconds < 0) {
      throw clientRefusalError(
        "setStatementTimeout takes a non-negative integer number of milliseconds"
      );
    }
    const err = [null];
    if (conn_set_statement_timeout(this.handle, milliseconds, err) !== 0) {
      throw takeError("conn_set_statement_timeout", err);
    }
  }

  // readOnly(fn) — run fn with the connection armed read-only (ADR-0887),
  // then restore the mode the connection had, whatever fn's outcome. fn may
  // be synchronous or async; readOnly resolves with its result. Inside it
  // the engine's plan gate refuses every statement that would change the
  // graph or the catalog at admission: query() throws a RelateError whose
  // code is Neo.ClientError.Statement.AccessMode (GQLSTATUS 42N02), nothing
  // is written and the connection stays usable. Reads, SHOW and EXPLAIN of
  // a read run. A transaction whose begin() and commit()/rollback() are
  // inside fn is read-only. Arming only narrows: a connection already read
  // stays read, the mode restored is exactly the one read on entry, and a
  // read-only open keeps its own refusal whatever the mode. The raw ABI
  // setter is never exposed. A failure to restore never replaces fn's own
  // error; it throws only when fn succeeded. The mode is connection-wide:
  // overlapping scopes keep it armed until the last one ends.
  async readOnly(fn) {
    if (typeof fn !== "function") {
      throw clientRefusalError("readOnly takes a function");
    }
    this._enterReadOnly();
    let result;
    try {
      result = await fn();
    } catch (e) {
      // Restoring must not mask fn's own failure.
      try {
        this._exitReadOnly();
      } catch (_restoreFailure) {
        // fn's error wins
      }
      throw e;
    }
    this._exitReadOnly();
    return result;
  }

  // The first scope in arms read and remembers the mode it found; the last
  // scope out restores it, so a scope that ends while another is still
  // running never lifts the other's refusal.
  _enterReadOnly() {
    if (this._readDepth === 0) {
      this._refuseSync("readOnly");
      const previous = conn_access_mode(this.handle);
      if (previous < 0) {
        throw clientRefusalError("readOnly: the connection is unusable");
      }
      this._setAccessMode(ACCESS_READ);
      this._readPrevious = previous;
    }
    this._readDepth += 1;
  }

  _exitReadOnly() {
    // Refuse before the counter moves: a refusal (an unawaited async query
    // still in flight) leaves the scope open and the count true.
    if (this._readDepth === 1) {
      this._refuseSync("readOnly");
      this._setAccessMode(this._readPrevious);
    }
    this._readDepth -= 1;
  }

  // The one crossing of the raw setter; never exported. The callers hold
  // the guard prologue.
  _setAccessMode(mode) {
    const err = [null];
    if (conn_set_access_mode(this.handle, mode, err) !== 0) {
      throw takeError("conn_set_access_mode", err);
    }
  }

  // cancel() — end the statement running on this connection at its next
  // poll (ADR-0906). The running call is a queryAsync on koffi's worker
  // thread, and cancel() is the one method that is safe beside it: it takes
  // no connection lock and no sync guard. The statement's promise rejects
  // with a RelateError whose code is
  // Neo.ClientError.Transaction.TransactionTimedOut and message "query
  // cancelled"; the connection stays usable. A cancel with no statement
  // running is dropped, never queued, so a late cancel cannot abort the
  // next statement — a caller that must be sure keeps calling until its
  // promise settles. A no-op after close(). Inside an explicit
  // transaction the cancelled statement fails the transaction, as a
  // timed-out one does.
  cancel() {
    if (this.cancelHandle !== null) cancel_handle_cancel(this.cancelHandle);
  }

  // close() disconnects the session: an open transaction is rolled back
  // first (the engine's behavior on disconnect). Idempotent; every
  // method but close() itself on a closed connection refuses with
  // ClosedError. A synchronous close refuses while an async query is in
  // flight — the same defined refusal as every other synchronous call,
  // because it must not free the handle under the worker thread's call
  // — so await the query, then close.
  close() {
    this._refuseWhileAsyncInFlight("close");
    const cancelHandle = this.cancelHandle;
    if (cancelHandle !== null) {
      this.cancelHandle = null;
      cancel_handle_free(cancelHandle);
    }
    releaseHandle(this, disconnect);
  }
}

module.exports = {
  Database,
  Connection,
  Result,
  ResultSummary,
  ResultGraph,
  ResultNotSingleError,
  RelateError,
  ClosedError,
  SyncRefusalError,
  CypherFloat,
  CypherDate,
  CypherTime,
  CypherLocalTime,
  CypherDateTime,
  CypherLocalDateTime,
  CypherDuration,
  CypherPoint,
  CypherVector,
  float,
};
