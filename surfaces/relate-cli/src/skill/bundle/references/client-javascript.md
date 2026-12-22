# JavaScript (Node.js) client: @relate/relate

## Install

```sh
npm install @relate/relate
```

Requires Node 18+; wraps the typed C ABI v2
(ADR-0502) via koffi — the client's own packages carry no install
scripts. The client checks
`relate_abi_version() === 2` at `require` time and refuses anything
else with an "incompatible librelate_ffi" error.

## Minimal usage

```js
const { Database } = require("@relate/relate");

const db = Database.open(":memory:"); // or "./mydata" / "./task.rl"
const conn = db.connect();
const result = conn.query("RETURN 1 AS n");
// result.columns: string[]  // ["n"]
// result.rows: object[]     // [{ n: 1 }] — keyed by column name; every
//                           // cell is the typed value walker's JS shape
//                           // (ADR-0502 §1): int64 lossless (number inside
//                           // ±2^53-1, bigint beyond — LABS-901), nodes
//                           // {kind, elementId, id, labels, properties},
//                           // relationships {kind, elementId, id, type,
//                           // startElementId, endElementId, startId, endId,
//                           // properties} (numeric ids = Cypher id() /
//                           // id(startNode(r)) / id(endNode(r)), ADR-0506),
//                           // temporals as component classes
// result.stats: object      // the 11 mutation counters, zeros included
// result.bookmark: string | null // "relate:<n>" after an auto-commit
//                           // write; null when it committed nothing
// result.queryType: "r" | "w" | "rw" | "s"   (ADR-0162 wire code)
// result.namespace: "neo4j" | "system" (resolved)
// result.plan: object | null — the relate.plan/v1 document (ADR-0381)
// a seek-started MATCH nests display-only fused children (ADR-0622) — ordinary `children` entries; the wire plan marks them with `FusedInto`; this document adds `fused_into`/`fused_metrics` (null on a real operator)
// a PROFILE operator's `actual.memo` — {probes, hits, inserts, refused, bytes, disabled_count[, kinds on the root]} — exists only when an expression memo was probed (ADR-0654); `bytes` is not part of `memory_bytes`
// a vector SEARCH's scan operator carries `actual.vector_scan` — {value_scan, companion, filter_first}, which path served it (ADR-0424; `value_scan: 1` = the companion declined to the exact sweep) and whether the filter-first pre-filter engaged (ADR-0894; the exact sweep's arm or the companion's survivor-mask arm, ADR-0893); `actual.fulltext_scan` ({postings_read, docs_scored, corpus_warm, corpus_built, corpus_cold, corpus_rebuilt, corpus_statement_built, corpus_delta, corpus_documents, build_enumerate_ms, build_read_tokenize_ms, build_assemble_ms}; ADR-0930, ADR-0973: warm serve vs cold / rebuilt / statement-built corpus, or corpus_delta (an exact-term hit ranked from the stale corpus plus the edited documents, no build), plus the build's documents and phase times, all 0 on a warm serve) is the fulltext twin and a `COMBINE` operator's `actual.combine` ({fused_entries, fused_bytes, sources: [{source, kind, index, candidates, vector_scan | fulltext_scan}]}) names each source's own path and counts (ADR-0897); `actual.expand_into` and `actual.hash_join` appear the same way, only when that operator ran
// result.notifications: object[] — engine-native query notifications
//                            (ADR-0363); [] on a plain run, populated by
//                            EXPLAIN and PROFILE (PROFILE adds the
//                            PROFILE-only EstimationMiss)
// result.single() / result.consume() / result.graph()   (ADR-0216)
// result.consume().elapsedMs: number — engine-reported milliseconds (ADR-0221)
// result.consume().parseMs / planMs / executeMs: number — the phase split of
//                            elapsedMs (ADR-0491); sum never exceeds the total
```

`conn.query(cypher, params?)` — `params` is a plain object lowered into the
typed params builder: every `$name` the statement references must be in it
(`null` is a value), or the query throws the engine's parameter-missing
error. Values: `null`, booleans, strings, numbers (integer-valued binds
INTEGER, otherwise FLOAT — **NaN and ±Infinity bind**), full-range
`bigint`s, arrays, plain objects, and the typed classes results decode to
(`CypherDate`, `CypherTime`, `CypherLocalTime`, `CypherDateTime`,
`CypherLocalDateTime`, `CypherDuration`, `CypherPoint`, `CypherVector`) —
a decoded value binds back unchanged. `float(1)` binds a FLOAT-typed 1.0.
Auto-commit unless `begin()` is open; `begin()` / `commit()` /
`rollback()` are an explicit transaction and `commit()` returns the
transaction's bookmark (`string | null`).

`conn.query` also works as a template tag (ADR-0222):
``conn.query`MATCH (p {name: ${name}}) RETURN p` `` — each interpolated
value becomes an auto-named `$p0` parameter, injection-safe by
construction; equal primitives dedup to one parameter (objects by
identity); unsupported values (`undefined`, functions, symbols,
non-plain objects, cyclic structures) throw `TypeError` at any depth; a
string that is not well-formed UTF-16 (a lone surrogate) rejects the
same way as a value, map key, parameter name, zone, dtype, namespace
name, database URI or statement text — instead of silently crossing as
U+FFFD; a
shared (acyclic) reference binds at each place it appears.

## Gotchas

- **A folder store that names its codec opens with no codec argument** —
  the first path open registers the installed `kind: codec` extensions
  as the process's codec provider, so a store whose `relate.yaml` declares
  `folder.codec` (or whose sidecar records a codec) resolves it. An
  uninstalled codec (`folder codec 'F' is not available`) or one outside
  the store's pin (`… does not match the store's pin`) throws `RelateError`
  (`kind: "StorageError"`).
- **PROFILE `actual.rows` can be `null`:** the engine did not count the operator's rows (a fold with no tally, ADR-0866).

- **`{ readOnly: true }` beside a writer needs a directory store** — a `.rl`
  bundle admits one process at a time, so the read-only open throws
  `RelateError` (`kind: "StorageError"`, message `storage locked: <path>`)
  until the writer closes.
- **A read-only handle is frozen at open** — it does not see commits the
  writer makes afterwards. Reopen for a fresh view, or serve the store with
  `relate serve --read-only=live` (it tails the writer's WAL) and query that.
- A result map key containing an interior NUL is refused with an error (the C ABI looks keys up NUL-terminated); string values keep their NULs.
- **Native library resolution** — the platform optional-dependency
  (`@relate/<platform>-<arch>`) is the normal path;
  `RELATE_LIB` (an explicit library path) overrides it when set; a repo
  checkout falls back to `target/debug` and `target/release` (build
  `relate-ffi` first). A missing library throws at `require` time and
  names all three locations. A library with the wrong ABI version (or none
  at all) also throws at `require` time (the version check).
- **"Blocked install script" warnings from bun/pnpm/deno are harmless** —
  they name koffi's install script, a cnoke source-build fallback for
  platforms without a prebuilt koffi binary. On all five published
  platforms koffi loads its prebuilt `@koromix/koffi-<platform>`
  optional dependency at `require` time, script or no script; install
  and query work unchanged. Nothing to approve.
- **Five platforms only** — `linux-x64`, `linux-arm64`, `darwin-x64`,
  `darwin-arm64`, `win32-x64`. Any other os/arch has no platform package;
  point `RELATE_LIB` at a self-built `librelate_ffi`.
- **Node 18+** — older runtimes are unsupported (`engines: node >=18`).
- **No per-column types** (ADR-0502) — every cell carries its own kind
  through the typed value walker, so discriminate per value (`typeof`,
  `kind`, `instanceof`), not per column. Byte arrays cross as a `Uint8Array` (ADR-0915; a `Uint8Array`/`Buffer`
  parameter binds one) and store as properties; a UUID crosses as its own kind (`UUID`) whose
  value is the canonical hyphenated text (ADR-0747) — JavaScript has no
  stdlib UUID type, so the text is the value and the kind discriminates it
  from a STRING.
- **Errors are typed, retry by flag** — every failure throws
  `RelateError` carrying the engine's own classification: `code` (the
  Neo4j status code), `gqlStatus`, `stage` (`"compile"` / `"runtime"` /
  `"internal"`), `retryable` (also `isRetriable`), `position` (`{line, column, offset}` when
  the engine located the error in the statement, ADR-0824; `null` otherwise)
  and `kind` (the
  machine binding kind, ADR-0745: `"StorageError"`, `"SyntaxError"`,
  `"WriteConflict"` — branch on it, never on the message; the message is
  the engine's own text for every engine error but the engine-internal
  variant, ADR-0745). Retry only
  `retryable === true` — the write-write conflict and the retryable
  workspace cap; never blind-retry. `stage === "internal"` (a poisoned
  handle, a caught panic): close and reopen instead of retrying.
- **Int64 beyond 2^53 is a bigint** — `RETURN 9007199254740993` is exactly
  `9007199254740993n`; pass big integers as `bigint` parameters, never
  through `Number` (LABS-901).
- **One transaction per connection** — `begin()` on a connection that has one throws `already in a transaction`, and every `query` / `queryAsync` on it runs inside it (no autocommit beside it, even while a `queryAsync` is queued). A failed statement fails the
  transaction (every later statement and commit is refused with
  `transaction failed; rollback required` until rollback). Concurrent work, or
  a read that must not join the transaction, goes on another `db.connect()`: it reads only
  committed data and runs its own transactions.
- **Async queries** — `conn.queryAsync(cypher, params?)` (and the tag
  form) runs the call on koffi's worker thread and rejects with the same
  typed `RelateError`. Overlapping calls on one connection are serialized;
  any sync call (`query`, `begin`, `commit`, `rollback`, `setNamespace`)
  while an async query is in flight on the same connection refuses with
  `SyncRefusalError`.
- **Classification without execution (ADR-0773)** —
  `conn.classify(cypher, params?)` (tag form and `classifyAsync` too)
  plans the statement **as sent** and never executes it: the resolved
  `Result` carries `queryType`, `writeRouted` (ADR-0937: `true` for writes,
  schema statements, constant-false dead writes and read-only `LOAD CSV`),
  `plan` and `notifications`, no rows.
  `classify("PROFILE CREATE (n)")` answers `"w"` and creates nothing; a
  syntax error throws the same text `query` reports (no `EXPLAIN`
  prefix). Same refusal contract as `query`/`queryAsync`.
- **Result ergonomics (ADR-0216)** — rows are column-keyed objects;
  `result.stats` carries the 11 mutation counters (snake_case, zeros
  included; Neo4j's counting: labels per node, every property write); `single()` throws `ResultNotSingleError` on zero or >1 rows;
  `consume()` returns `{ counters, namespace, queryType, writeRouted, elapsedMs,
  parseMs, planMs, executeMs, bookmark }` (`elapsedMs` is engine-reported — parse,
  plan and run, ADR-0221; `parseMs`/`planMs`/`executeMs` are its phase
  split, ADR-0491 — three disjoint windows whose sum never exceeds the
  total);
  `graph()` returns the result's unique entities
  (`{ nodes, relationships }`, first-seen order, dedup'd by element id).
  Entity values are the decoded shapes `{kind, elementId, id, labels,
  properties}` / `{kind, elementId, id, type, startElementId,
  endElementId, startId, endId, properties}` — the numeric ids are the
  deprecated Cypher `id()` / `id(startNode(r))` / `id(endNode(r))`
  (ADR-0506, number-or-bigint by value; prefer `elementId`), and the
  `kind` tag (`"node"`/`"relationship"`) is the
  dispatch key, never key-presence guessing. `queryType` is the plan-time
  classification (`"r"`/`"w"`/`"rw"`/`"s"`; EXPLAIN reports the wrapped
  statement's type without executing it) and `namespace` is the
  statement's *resolved* namespace — the `USE` target when the statement
  carries one, else the session namespace (ADR-0285). A value outside
  either vocabulary throws `ABI contract violated: ...` (as in Go).
- **Query notifications (ADR-0363)** — `result.notifications` and
  `result.consume().notifications` are always an array: `[]` on a plain
  run (derivation is opt-in with the plan tree), the plan-time list on
  `EXPLAIN` and `PROFILE` (`PROFILE` adds the `EstimationMiss` kind). Each
  entry carries `code`,
  `gql_status`, `severity` (`"INFORMATION"` / `"WARNING"`), `category`
  (`"PERFORMANCE"` / `"UNRECOGNIZED"` / `"DEPRECATION"` / `"SCHEMA"` / `"HINT"`), `title`,
  `description` (the diagnosis) and `remedy` (the action to take), plus
  `operator_id` on operator-scoped kinds. There is no `position` key —
  render the remedy rather than jumping to source.
- **One writer process per database** — the same single-writer rule as the
  CLI applies; `:memory:` is ephemeral.
- **Close handles; don't rely on GC** — `conn.close()` disconnects (an
  open transaction rolls back) and `db.close()` releases the store: the
  one way a file store becomes reopenable in this process (connections
  hold the engine, so the store releases when the last one closes).
  Both idempotent; every method but `close()` itself on a closed handle
  throws `ClosedError` (an `instanceof` check, like Go's `ErrClosed`); a
  synchronous call while an async query is in flight on the connection
  throws its own type, `SyncRefusalError`; a garbage-collected handle is
  closed by a finalizer — a safety net with nondeterministic timing,
  never the prompt path.
- **Experimental Vortex store (ADR-0703)** — set
  `process.env.RELATE_PREVIEW = "vortex-store"` before the **first** open:
  the variable is process-global, so every `Database.open` in the process
  attaches the store. The native library must be a build with the
  `vortex-store` feature enabled (a default build fails the open closed
  naming the feature); the per-open alternative is the engine's typed
  `OpenOptions.preview` opt-in (ADR-0719), which the wasm bindings
  carry as the `preview` parameter and Python as the `preview=`
  keyword. Answers, the dialect and the checkpoint format are
  unchanged.

Full contract: `docs/api/javascript/spec.md` (types, errors, lifecycle,
namespaces).
- **Statement timeout (ADR-0692):** `conn.setStatementTimeout(ms)` bounds each statement on the connection (`0` clears; the default is none). A statement past it throws a `RelateError` (`query timed out after …`); the connection stays usable. The budget covers parsing and planning as well as execution (ADR-0979).
- **Cancel (ADR-0906):** `conn.cancel()` ends the statement a `queryAsync` is running (from a timer or another handler); the promise rejects with `query cancelled` (code `Neo.ClientError.Transaction.TransactionTimedOut`). A cancel between statements does nothing, so repeat it until the promise settles; a no-op after `close()`.
- **Read-only scope (ADR-0887):** `await conn.readOnly(() => ...)` runs the body with the connection armed read-only and restores the previous mode: a write is refused at admission with code `Neo.ClientError.Statement.AccessMode` (`42N02`), reads run, a transaction begun and ended inside is read-only, arming only narrows, and a read-only open keeps its own `42N18` refusal. Untrusted-query recipe: read-only scope + statement timeout + a row bound you apply.
- **Bundle bytes open and clone (ADR-0835):** `Database.openBytes(bytes)` opens the store a `.rl` bundle's bytes carry (`Uint8Array` — a `Buffer` is one; anything else is a `TypeError`) as a read-only view — no host file, no lock, no filesystem touch on the source side; writes and checkpoints fail with the engine's read-only refusal (`kind: "WriteOnReadOnlyAccessDatabase"`). `Database.cloneFromBytes(bytes, dest)` publishes the same bytes into a new writable store at `dest` (suffix-inferred format — `.rl`/legacy `.cl` a bundle, anything else a Native directory; exclusive create; failure cleanup; a refused source never creates the destination); it returns no handle — `Database.open(dest)` afterwards. Malformed bytes throw the engine's `StorageError` (`not a Relate .rl bundle`), never an empty database. Runnable example: `docs/api/javascript/examples/bundle_bytes.js`.
