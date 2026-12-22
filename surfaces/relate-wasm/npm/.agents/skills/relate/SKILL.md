---
name: relate
description: Relate is an embedded openCypher graph database, and this is its browser/WebAssembly package (@relate/relate-wasm). Use this skill when writing JavaScript or TypeScript that runs a graph database with Cypher in a browser, a worker or Node via WebAssembly — init, execute and the JSON envelope, parameters, transactions, OPFS storage, fetched .rl bundles, and recovering from traps.
---

# Relate (browser / WebAssembly)

Relate embeds a full openCypher engine in-process, compiled to WebAssembly
(a wasm-bindgen `--target web` ESM bundle; no server, no subprocess).
`npm install @relate/relate-wasm`. The engine is single-threaded with a
JSON snapshot codec: no Parquet, no background checkpointing.

## Connect and query

```js
import init, { RelateDb } from "@relate/relate-wasm";

await init();                         // fetches relate_bg.wasm before any use

const db = new RelateDb();            // in-memory database
db.execute("CREATE (:Person {name: $name})", JSON.stringify({ name: "Alice" }));
const result = JSON.parse(db.execute("MATCH (p:Person) RETURN p.name AS name", null));
if (result.error) throw new Error(result.error);
for (const row of result.rows) console.log(row.name);
```

`execute(query, paramsJson)` runs one statement; `paramsJson` is a JSON
object string, or `null` for none. A statement that references a missing
parameter fails with `ParameterMissing`. `executeScript(script, paramsJson)`
runs several statements and returns one envelope per statement.

## The envelope

`execute` returns a **string**: always `JSON.parse` it. Fields: `columns`,
`columnTypes`, `rows` (column-keyed objects, not arrays), `stats`,
`notifications` (always present, empty on a plain run), `error`
(`string | null`). Engine errors (parse, planning, execution) do **not**
throw — they arrive in `error`; check it on every call. A statement
rejected at a source position also carries `line`, `column` and `offset`.

`JSON.parse` rounds integers beyond ±(2^53 − 1). Parse with `parseEnvelope`
from `@relate/relate-wasm/envelope.js` instead: such integers come back as
`bigint`, small ones and floats stay `number`.

## Transactions and access mode

`BEGIN` / `COMMIT` / `ROLLBACK` as statements are parse errors; use the
methods: `db.begin()`, `db.commit()` (returns the bookmark `relate:<n>`, or
`undefined` when it committed nothing), `db.rollback()`. Statements between
`begin()` and the end — including a whole `executeScript` — run inside the
transaction. After a failed statement the transaction stays failed until
`rollback()`. `db.reset()` discards an open transaction.

`db.execute(query, paramsJson, { readOnly: true })` runs one statement under
the read access mode; a write comes back as an `error` envelope and the
data is untouched. `db.classify(query, paramsJson)` plans the statement and
never executes it: the envelope carries `queryType` (`"r"`, `"w"`, `"rw"`,
`"s"`), `writeRouted` (`boolean`, ADR-0937: `true` for writes, schema
statements, constant-false dead writes and read-only `LOAD CSV`), and the plan,
with no rows.

## Storage

- `new RelateDb()` is `:memory:` and may run on the page thread.
- `await RelateDb.open("opfs://<name>")` is the durable browser store
  (`<name>`: 1–64 characters of `[A-Za-z0-9_-]`). It runs **only in a
  dedicated worker** (`FileSystemSyncAccessHandle`); on the page thread it
  throws.
- A `.rl` bundle fetched by the host: `RelateDb.openBundle(bytes)` gives a
  read-only handle (page thread is fine); `await RelateDb.cloneBundle(bytes,
  "opfs://name")` materializes it into an empty writable OPFS store (worker
  only; an existing name refuses). `bytes` is the exact file contents:
  `new Uint8Array(await (await fetch(url)).arrayBuffer())`.
- `db.exportBundle()` gives the handle's store back as `.rl` bundle bytes
  (`Uint8Array`) to download or save; export reads and never writes, so
  memory, OPFS and read-only handles all export, and the bytes reopen with
  `openBundle`. The image keeps the handle's own codec (JSON or Markdown on
  wasm32). Uncommitted transaction writes are not in the image.
- The bundle's checkpoint must be JSON or Markdown. A Parquet checkpoint
  refuses to open; republish it with
  `relate clone --to-snapshot-format json data.rl web.rl` (a store already
  on the JSON codec exports browser-openable bytes directly).
- A read-only handle is a frozen snapshot: it never sees later commits.

## Limits and traps

- `db.setStatementTimeout(ms)` bounds each following statement (`0` or
  `undefined` clears); a timed-out statement returns an error envelope and
  the handle stays usable. The deadline is polled, not timer-driven.
- `db.setCancelSignal(new Int32Array(new SharedArrayBuffer(4)))` registers a
  host flag; `Atomics.store(flag, 0, 1)` from another thread ends the running
  statement with `query cancelled`. It needs a cross-origin-isolated page and
  the `RelateDb` in a worker. Clear the flag after `execute` settles.
- A Rust panic or stack exhaustion traps the module (`WebAssembly.RuntimeError`);
  the instance is dead and refuses every later call with `engine poisoned: …
  reload the module and reopen the database` — create a new worker or reload.
  Classify with
  `isWasmTrap` from `@relate/relate-wasm/trap.js`; `false` means the instance
  is still usable.
- Deep nesting is bounded by a host-stack budget on wasm (about 188
  nested expressions, about 52–72 nested subquery or `FOREACH` bodies, mixes
  summed) rather than the 500 levels of the other surfaces; past it the
  envelope carries `maximum nesting depth exceeded` and the handle stays
  usable. See the wasm spec's query input limits.
- There is no byte-array property type, and no live (follow) read mode.

## Gotchas

- Bundlers that move assets need the wasm URL passed in: with Vite,
  `import wasmUrl from "@relate/relate-wasm/relate_bg.wasm?url"` then
  `await init(wasmUrl)`. Node's `fetch` has no `file:` scheme: read the
  `.wasm` from disk and call `init({ module_or_path: bytes })`.
- Checking the generated `relate.d.ts` without `skipLibCheck` needs
  `"lib": ["esnext", "dom"]`.

Full contract: `docs/api/wasm/spec.md` in the Relate repository (API, build
pipeline, wire envelope).
