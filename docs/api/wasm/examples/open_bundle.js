// Open a fetched .rl bundle's bytes (ADR-0835, ADR-0836): the host owns
// the fetch, the engine opens the bytes as an ephemeral read-only view —
// no OPFS pool, no filesystem touch. Assumes relate.js and relate_bg.wasm
// are next to this file (see docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();

// The host's own I/O: this example fetches a fixture bundle (tracked.rl,
// one :Tracked node, JSON codec — the format a wasm32 build decodes)
// served beside itself; the test runner stages the committed fixtures
// from testdata/bundles/. A browser page fetches its own URL the same
// way.
const response = await fetch(new URL("./tracked.rl", import.meta.url));
const bytes = new Uint8Array(await response.arrayBuffer());

const db = RelateDb.openBundle(bytes);

const found = JSON.parse(db.execute("MATCH (n:Tracked) RETURN count(n) AS c", null));
if (found.rows[0].c !== 1) {
  throw new Error("expected the bundle's node, got: " + JSON.stringify(found));
}

// The handle is read-only by construction: a write is refused in the
// envelope, and reset() throws the same refusal.
const refused = JSON.parse(db.execute("CREATE (:Nope)", null));
if (typeof refused.error !== "string" || !refused.error.includes("read-only")) {
  throw new Error("expected the read-only refusal: " + JSON.stringify(refused));
}
let resetThrew = false;
try {
  db.reset();
} catch (err) {
  resetThrew = String(err).includes("read-only");
}
if (!resetThrew) {
  throw new Error("expected reset to refuse a read-only handle");
}

// A Parquet-checkpoint bundle refuses with the fix a page can act on:
// the wasm32 build decodes JSON checkpoints only (ADR-0085, ADR-0105),
// and the error names the republish command.
const parquet = await fetch(new URL("./tracked-parquet.rl", import.meta.url));
let parquetRefusal = null;
try {
  RelateDb.openBundle(new Uint8Array(await parquet.arrayBuffer()));
} catch (err) {
  parquetRefusal = String(err);
}
if (parquetRefusal === null || !parquetRefusal.includes("parquet snapshot codec is not compiled into this build")) {
  throw new Error("expected the parquet-checkpoint refusal, got: " + parquetRefusal);
}
if (!parquetRefusal.includes("republish the bundle with `relate clone --to-snapshot-format json")) {
  throw new Error("expected the refusal to name the fix, got: " + parquetRefusal);
}
console.log("parquet refusal:", parquetRefusal);
