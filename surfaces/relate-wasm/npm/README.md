# @relate/relate-wasm

Relate — an embedded, in-memory property graph engine with an openCypher
query front-end — compiled to WebAssembly for the browser.

```sh
npm install @relate/relate-wasm
```

## Usage

```js
import init, { RelateDb } from "@relate/relate-wasm";

await init();

const db = new RelateDb(); // in-memory database
const wireJson = db.execute("RETURN 1 AS n", null);
const result = JSON.parse(wireJson); // use parseEnvelope (see below) for INTEGERs past 2^53 - 1
// result.columns: string[]                  // ["n"]
// result.rows: Array<Record<string, unknown>> // [{ n: 1 }]
// result.stats: { nodes_created, ... }
// result.error: string | null               // null on success
```

`execute(query, paramsJson)` runs one Cypher statement and returns the
standard Relate wire envelope as a JSON string. `paramsJson` is a JSON
object string, or `null`/blank for none. Engine errors (parse, planning,
execution) flow through `error` in the envelope; they do not throw.

### Transactions

`begin()` / `commit()` / `rollback()` expose the connection's explicit
transaction. Statements between `begin()` and the end — including a
whole `executeScript` — run inside it: they see their own uncommitted
writes and stay non-durable until `commit()`, which returns the store's
bookmark (`relate:<n>`) or `undefined` when the transaction committed
nothing. `rollback()` discards the writes; dropping the handle
(including `reset()`) discards an open transaction. `BEGIN` / `COMMIT` /
`ROLLBACK` as Cypher are parse errors — the methods are the surface.

```js
db.begin();
db.execute("MATCH (i:I) SET i.closed = true", null);
// the transaction's own write is visible to the next read
db.rollback();
```

### TypeScript

The generated `relate.d.ts` declares `Symbol.dispose` (wasm-bindgen's
Disposable support) and the browser globals `init()` accepts
(`RequestInfo`, `Response`, `WebAssembly`), so a tsconfig that checks
declaration files (`skipLibCheck` off) needs `"lib": ["esnext", "dom"]`.
With `skipLibCheck` on — the common default — the types resolve under any
modern lib set.

### Bundlers: passing the .wasm URL

`await init()` fetches `relate_bg.wasm` relative to the module, which
works when the file is served next to the bundle. Bundlers that move assets
need the `.wasm` URL handed to `init` explicitly. With Vite, for example:

```js
import init, { RelateDb } from "@relate/relate-wasm";
import wasmUrl from "@relate/relate-wasm/relate_bg.wasm?url";

await init(wasmUrl);
```

### 64-bit integers: parseEnvelope

`execute` returns the envelope as JSON text, and `JSON.parse` rounds any
integer beyond ±(2^53 − 1). `parseEnvelope` from `envelope.js` parses the
same text exactly: an integer is a `number` when exactly representable and a
`bigint` otherwise (the JavaScript client's policy); floats stay `number`.

```js
import { parseEnvelope } from "@relate/relate-wasm/envelope.js";

const row = parseEnvelope(db.execute("RETURN 9007199254740993 AS n", null)).rows[0];
row.n === 9007199254740993n; // true; JSON.parse gives 9007199254740992
```

### Traps: isWasmTrap

A Rust panic on wasm32 traps the module, which JS observes as a
`WebAssembly.RuntimeError`. Stack exhaustion traps it too, worded per engine
(`Maximum call stack size exceeded` in Chromium/WebKit, `too much recursion`
in Firefox), and the overflowed instance throws `recursive use of an object
detected…` on the next call. The instance is unusable after any of these and
must be replaced (a new worker, or a page reload). The shipped `trap.js`
exports the classifier:

```js
import { isWasmTrap } from "@relate/relate-wasm/trap.js";

try {
  db.execute("RETURN 1", null);
} catch (err) {
  if (isWasmTrap(err)) {
    // the instance is dead; replace it
  } else {
    throw err;
  }
}
```

### Durable storage: OPFS

`opfs://<name>` is the durable browser store. It only works in a dedicated
worker (it uses `FileSystemSyncAccessHandle`), so run the database there:

```js
// inside a dedicated worker
import init, { RelateDb } from "@relate/relate-wasm";

await init();
const db = await RelateDb.open("opfs://my-graph");
```

`<name>` is one segment of 1–64 characters from `[A-Za-z0-9_-]`. On the page
thread the call throws an error saying OPFS needs a dedicated worker.
`new RelateDb()` (in-memory) may run on the page thread.

### Fetched `.rl` bundles: openBundle / cloneBundle / exportBundle

The host owns the `fetch()`; the engine takes the bytes. `RelateDb.openBundle(bytes)`
opens a `.rl` bundle's bytes as a read-only handle (page thread fine — no OPFS
involved), and `await RelateDb.cloneBundle(bytes, "opfs://name")` materializes
them into a writable OPFS store, returning its handle (worker only):

```js
const response = await fetch("./graph.rl");
const bytes = new Uint8Array(await response.arrayBuffer());

const view = RelateDb.openBundle(bytes);          // read-only, in memory
const db = await RelateDb.cloneBundle(bytes, "opfs://graph"); // writable store
```

The reverse is `db.exportBundle()`: it returns the handle's store as the exact
bytes of a `.rl` bundle (a `Uint8Array`), ready to download, upload or save,
and the same bytes reopen through `openBundle` — the image keeps the handle's
own codec (the one `clone` keeps), and wasm32 decodes both codecs a handle
there can hold, JSON and Markdown. Export reads and never writes, so every
handle exports — in-memory, OPFS, and the read-only view. Commits after the
last checkpoint are in the image, and an open explicit transaction is
excluded (the image is the last committed state).

The clone's destination pool must be empty — a name that already holds a
store refuses `clone destination already exists`. wasm32 has no Parquet
codec: browser-openable bundles need a JSON or Markdown checkpoint or none
yet. A native store already on the JSON codec exports a browser-openable
image directly; a Parquet-codec store is republished with
`relate clone --to-snapshot-format json`; a Parquet-checkpoint bundle
refuses with the codec-unavailable error. Malformed bytes throw the engine's
typed storage error, never an empty database.

### Preparing a bundle for the browser

A `.rl` written by a native default open carries a Parquet checkpoint,
which the wasm32 build does not decode (ADR-0085, ADR-0105); so does a
native `export_bundle` of a Parquet-codec store — an export of a store
already on the JSON codec needs no republish. Such a bundle refuses on
`openBundle`/`cloneBundle` with

```
storage error: parquet snapshot codec is not compiled into this build (the browser (wasm32) build reads JSON or Markdown checkpoints only — republish the bundle with `relate clone --to-snapshot-format json SOURCE DEST.rl`)
```

Republish it where the bundle lives — `relate info data.rl` names the
codec first — and catch the refusal on the page to show the fix:

```sh
relate clone --to-snapshot-format json data.rl web.rl
```

```js
try {
  db = RelateDb.openBundle(bytes);
} catch (err) {
  if (String(err).includes("republish the bundle")) {
    showHint("This bundle needs a JSON checkpoint — republish it with " +
             "`relate clone --to-snapshot-format json` and refetch.");
  } else throw err;
}
```

## License

Apache-2.0
