# WASM package — description

`relate-wasm` is the browser-embeddable build of Relate: a
`wasm-bindgen` wrapper around `relate::Database`, built by
`scripts/build-wasm.sh` as a `--target web` bundle (ADR-0084,
ADR-0100). It ships on npm as `@relate/relate-wasm` (ADR-0278);
the in-tree build remains for development and for hosts that copy the
bundle. It is the
smallest surface for running Cypher in a page with no server.

`new RelateDb()` is still `:memory:` (ADR-0051). A dedicated worker
can `await RelateDb.open("opfs://<name>")` (ADR-0145): a synchronous
slot-pool VFS on Origin Private File System sync access handles, JSON
snapshots, no background threads (ADR-0085). IndexedDB and native
filesystem paths are not a wasm store.

A page that `fetch()`es a `.rl` bundle has its two entry points
(ADR-0836): `RelateDb.openBundle(bytes)` loads the bytes as an
ephemeral read-only view — the host owns the fetch, the engine parses
the container in memory — and
`await RelateDb.cloneBundle(bytes, "opfs://name")` materializes the
bytes into a writable OPFS store and returns its handle, so a
downloaded graph becomes a durable browser store with one call. The
reverse direction ships too (ADR-0935): `db.exportBundle()` hands any
handle's store — in-memory, OPFS, or the read-only bundle view — back
as the exact bytes of a `.rl` bundle, so a page can download, upload
or save its graph. The image keeps the handle's own codec — the one
`clone` keeps (ADR-0163) — so the exporting build's own `openBundle`
decodes what it exported. The wasm32 build decodes bundles whose
checkpoint is JSON or Markdown, or none yet: a JSON handle's export is
browser-openable as-is, and a Parquet source (a native default store)
is republished with `relate clone --to-snapshot-format json`; a
Parquet-checkpoint bundle refuses with the codec-unavailable error.

### Preparing a bundle for the browser

The wasm32 build has no Parquet codec (ADR-0085, ADR-0105 — the
browser bundle stays small), and a `.rl` written by a native default
open carries a Parquet checkpoint. Such a bundle refuses on
`openBundle`/`cloneBundle` with

```
storage error: parquet snapshot codec is not compiled into this build (the browser (wasm32) build reads JSON or Markdown checkpoints only — republish the bundle with `relate clone --to-snapshot-format json SOURCE DEST.rl`)
```

The fix is one command on the machine that has the bundle:

```sh
relate info data.rl                       # the snapshot line names the codec first
relate clone --to-snapshot-format json data.rl web.rl
```

and a page that catches the refusal can say the same thing to a user:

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

`execute` runs one statement; `executeScript` runs a script of several
with the engine's own runner (ADR-0131), which splits with the same
scanner as the CLI and stops at the first error. `begin` / `commit` /
`rollback` expose the connection's explicit transaction (ADR-0028,
ADR-0775): a page can set a value, read it back, and undo it as one
unit — the writes are visible to its own reads and durable only at
`commit`, whose bookmark it returns — instead of a second compensating
write that a closed tab or a failed call would leave behind.
`classify` (ADR-0773)
plans one statement as sent and never executes it: its envelope is
`execute`'s shape plus `queryType`, the plan-derived classification an
access gate reads. `renderResult` turns a
script's result into a recording (a `table` or `gram` text, ADR-0132),
the canonical text form a host keeps for a result, so it reads the same
wherever it is rendered. `isWasmTrap`
(in `trap.js`, shipped with the bundle) tells hosts when a call trapped
the instance.

Beyond the snippets in `examples/`, nothing in this repository consumes
the bundle. The relate-web repository copies the built bundle (`surfaces/relate-wasm/pkg/`) and serves
it to its home page console, its cookbook pages (ADR-0528), and the
playground (ADR-0530). The cookbook pages run recipe steps through the
bundle in a Web Worker, so a runaway query can be stopped by terminating
the worker, and record each step's result with `renderResult`; the
playground opens the default in-memory database in a worker. They are
consumers, not the product.
