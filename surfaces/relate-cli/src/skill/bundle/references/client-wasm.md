# Browser/WASM client: @relate/relate-wasm

## Install

```sh
npm install @relate/relate-wasm
```

The package is a wasm-bindgen `--target web` ESM bundle; build it from
a repo checkout with `make build-wasm` (writes `surfaces/relate-wasm/pkg/`).

## Minimal usage

```js
import init, { RelateDb } from "@relate/relate-wasm";

await init();

const db = new RelateDb(); // in-memory database
const result = JSON.parse(db.execute("RETURN 1 AS n", null));
// result.columns: string[]                    // ["n"]
// result.columnTypes: string[]                // ["INTEGER"]
// result.rows: Array<Record<string, unknown>> // [{ n: 1 }]
// result.stats: { nodes_created, ... }
// result.notifications: Array<Record<string, unknown>> // [] on a plain run
// result.error: string | null                 // null on success
```

`execute(query, paramsJson)` runs one statement; `paramsJson` is a JSON
object string, or `null`/blank for none. A statement that references a
parameter missing from it fails with `ParameterMissing: Expected
parameter(s): <names>` (no `null` binding). `execute(query, paramsJson, { readOnly: true })` runs that one statement
under the read access mode on a writable handle: a write is refused as an
`error` in the envelope (no stats, data untouched) and the handle's mode is
unchanged; an unknown option key is an error envelope too. `executeScript(script, paramsJson)`
runs several and returns one envelope per statement. `begin()` /
`commit()` / `rollback()` expose the connection's explicit transaction
(ADR-0028, ADR-0775): statements between `begin()` and the end —
including a whole `executeScript` — run inside it, see their own
uncommitted writes, and stay non-durable until `commit()`, which
returns the store's bookmark (`relate:<n>`) or `undefined` when it
committed nothing. `reset()` discards an open transaction (connection
drop is the implicit rollback).

## Gotchas

- **Read-only means a frozen snapshot** — the handle does not see later commits from a writer, and this client has no live (follow) mode (only the Rust engine and the CLI have). Reopen for a fresh view, or query `relate serve --read-only=live`, which tails the writer's WAL.
- **`await init()` before any use** — it fetches `relate_bg.wasm`
  relative to the module. Bundlers that move assets need the URL handed in
  explicitly. With Vite:
  `import wasmUrl from "@relate/relate-wasm/relate_bg.wasm?url"`
  then `await init(wasmUrl)`. In Node, `fetch` has no `file:` scheme — read
  the `.wasm` from disk and pass the bytes to `init()`.
- **TypeScript lib set** — the generated `relate.d.ts` declares
  `Symbol.dispose` (wasm-bindgen's Disposable support) and the browser
  globals `init()` accepts, so checking it without `skipLibCheck` needs
  `"lib": ["esnext", "dom"]`; with `skipLibCheck` on, the types resolve
  under any modern lib set.
- **Nesting is budgeted by host stack** — the browser build has no worker
  thread, so the nesting cap is a joint host-stack budget (about 188 nested
  expressions, about 52–72 nested subquery or `FOREACH` bodies, mixes summed)
  instead of the 500 levels of the other surfaces; a statement past it returns
  the `maximum nesting depth exceeded` error envelope and the handle stays
  usable (wasm spec, "Query input limits").
- **Wire-JSON envelope** — `execute` returns a **string**; always
  `JSON.parse` it. Rows are column-keyed objects (`[{ n: 1 }]`), not
  positional arrays. Engine errors (parse, planning, execution) flow through
  `error` in the envelope — they do not throw; check `result.error`. A
  statement rejected at a source position also carries `line`, `column`
  and `offset` in the envelope (absent otherwise).
- **`notifications` is always there** — the envelope carries an ADR-0363
  `notifications` array (`code`, `gql_status`, `severity`, `category`,
  `title`, `description`, `remedy`, plus `operator_id` on operator-scoped
  kinds). It is empty on a plain run and holds the plan-time list on
  `EXPLAIN`/`PROFILE`, e.g. `Neo.ClientNotification.Statement.CartesianProduct`
  for a disjoint multi-pattern `MATCH`. `renderResult` ignores the key.
- **OPFS is worker-only** — `await RelateDb.open("opfs://<name>")` is the
  durable browser store (`<name>`: one segment, 1–64 chars of
  `[A-Za-z0-9_-]`) and only runs in a dedicated worker
  (`FileSystemSyncAccessHandle`); on the page thread it throws.
  `new RelateDb()` (`:memory:`) may run on the page thread.
- **Fetched `.rl` bundles: `openBundle` / `cloneBundle`** — the host owns
  the `fetch()`, the engine takes the bytes (ADR-0836).
  `RelateDb.openBundle(bytes)` returns a read-only handle over the
  bundle's bytes (writes and `reset` refuse; no OPFS involved, page
  thread fine). `await RelateDb.cloneBundle(bytes, "opfs://name")`
  materializes the bytes into a writable OPFS store and returns its
  handle (worker only). The destination pool must be empty — a name that
  already holds a store refuses `clone destination already exists`; wipe
  it first (`reset()` on a handle there). Bundle bytes must be the exact
  contents of a `.rl` file: `new Uint8Array(await (await
  fetch(url)).arrayBuffer())`.
- **Hand a store back as bytes: `db.exportBundle()`** — returns the
  handle's store as the exact bytes of a `.rl` bundle (ADR-0935), a
  `Uint8Array` a page can download, upload or save; the same bytes
  reopen through `openBundle` or a native `relate` open. The image keeps
  the handle's own codec (the one `clone` keeps): a JSON handle exports
  a JSON image and a Markdown vault view a Markdown image, both of which
  this build's `openBundle` decodes. Export reads and never writes, so
  every handle exports — `:memory:`, OPFS and the read-only `openBundle`
  view. Uncheckpointed commits are in the image, and an open explicit
  transaction is excluded (the image is the last committed state; it
  does not refuse).
- **Bundles for the browser carry a JSON or Markdown checkpoint** —
  wasm32 has no Parquet codec (ADR-0085, ADR-0105): a bundle whose
  checkpoint is Parquet refuses on both `openBundle` and
  `cloneBundle` with
  `storage error: parquet snapshot codec is not compiled into this build (the browser (wasm32) build reads JSON or Markdown checkpoints only — republish the bundle with \`relate clone --to-snapshot-format json SOURCE DEST.rl\`)`.
  Republish a Parquet-codec store with
  `relate clone --to-snapshot-format json data.rl web.rl` (`relate info
  data.rl` names the codec first); a store already on the JSON codec
  exports a browser-openable image directly, and a bundle with no
  checkpoint yet opens too. Malformed bytes throw the engine's typed
  storage error (never an empty database).
- **`isWasmTrap` for poisoned instances** — a Rust panic traps the module
  (JS sees a `WebAssembly.RuntimeError`), and so does stack exhaustion
  (`Maximum call stack size exceeded` in Chromium/WebKit, `too much
  recursion` in Firefox). The instance is dead and refuses every later
  call with `engine poisoned: … reload the module and reopen the database`,
  marked `code: "ENGINE_POISONED"` (an envelope `error` for `execute`/`classify`/`executeScript`, a throw
  elsewhere, on every handle and on a new `RelateDb`): replace it (new
  worker or page reload). Classify with `isWasmTrap` from
  `@relate/relate-wasm/trap.js`; false means the instance is still
  usable.
- **Parse results with `parseEnvelope` for 64-bit integers** — `JSON.parse`
  on an envelope rounds any INTEGER beyond ±(2^53 − 1). Import
  `parseEnvelope` from `@relate/relate-wasm/envelope.js`: such integers come
  back as `bigint`, small ones and floats stay `number`.
- **Byte arrays are base64 text** (ADR-0915) — a result byte array arrives
  as a padded base64 string with column type `BINARY`; it can be stored as
  a property, a list holding one is refused.
- **JSON snapshots, single-threaded** — no Parquet codec and no background
  checkpointing on wasm32; `:memory:` and OPFS both use the JSON codec.
- **Physical memory backstop (ADR-0975)** — on wasm32, execution is protected
  by a cooperative physical memory backstop polled every 1,024 ticks. Unconfigured
  handles default to a **512 MiB** live allocation delta ceiling
  (`resource limit exceeded: wasm-default-memory-limit`), while configured handles
  enforce `options.concurrentLogicalWorkspaceLimit`
  (`resource limit exceeded: concurrent-logical-workspace-limit`). The 512 MiB
  default counts live allocation delta since statement start (writes included),
  so a single large write/`CREATE` adding > 512 MiB of live data in one statement
  on an unconfigured handle is refused unless raised via
  `options.concurrentLogicalWorkspaceLimit` (e.g.,
  `{ concurrentLogicalWorkspaceLimit: 1024 * 1024 * 1024 }`) or split into smaller
  statements. In addition, total linear memory is checked against a **1.5 GiB** hard
  ceiling (`resource limit exceeded: wasm-linear-memory-limit`), gated on growth
  during the statement. Both limits return a typed error envelope and leave the
  handle intact; after a linear-memory refusal, subsequent statements that reuse
  freed heap pages without growing linear memory further continue to succeed cleanly.

Full contract: `docs/api/wasm/spec.md` (API, build pipeline, wire envelope).
The package also ships a library skill at `.agents/skills/relate/SKILL.md`
(hand-written, so a change here updates it too).
- **Classification without execution (ADR-0773):** `db.classify(query, paramsJson)` plans the statement **as sent** and never executes it; the envelope is `execute`'s shape plus `queryType` (`"r"`/`"w"`/`"rw"`/`"s"`) and `writeRouted` (`boolean`, ADR-0937: `true` for writes, schema statements, constant-false dead writes and read-only `LOAD CSV`), with `plan`/`notifications` populated and no rows — the access gate's classifier. A syntax error's `error` echoes the caller's own statement (no `EXPLAIN` prefix); `renderResult` renders the envelope like any other.
- **Statement deadline (ADR-0815):** `db.setStatementTimeout(ms)` bounds each following statement; past it the statement returns a `timed out` error envelope and the handle stays usable (`0`/`undefined` clears). The deadline is polled, not timer-driven, so a statement ends at its next poll. `db.setCancelSignal(new Int32Array(new SharedArrayBuffer(4)))` registers a host flag (ADR-0870): `Atomics.store(flag, 0, 1)` from another thread ends the running statement with `query cancelled`; the host clears it (`Atomics.store(flag, 0, 0)`) after `execute` settles. Needs a cross-origin-isolated page in a browser; the `RelateDb` lives in a worker. The budget covers parsing and planning as well as execution (ADR-0979).
- **Transactions are methods, not Cypher (ADR-0028 §8, ADR-0775):** `BEGIN` / `COMMIT` / `ROLLBACK` as statements are parse errors — use `db.begin()` / `db.commit()` / `db.rollback()`. Nested `begin()` throws `already in a transaction`; `commit()` / `rollback()` without one throw `no transaction`; after a failed statement the transaction stays failed until `rollback()` (`transaction failed; rollback required`).
