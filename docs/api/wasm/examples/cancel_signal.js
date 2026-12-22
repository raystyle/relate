// Cancel a running statement from outside its thread (ADR-0870). The page
// creates a SharedArrayBuffer, posts it to the worker that owns the
// RelateDb, and the worker registers it with setCancelSignal. Setting the
// flag (Atomics.store(flag, 0, 1)) from any thread ends the running
// statement with a "query cancelled" error and leaves the database usable;
// the host clears the flag once execute has settled. Assumes relate.js and
// relate_bg.wasm are next to this file (see docs/api/wasm/spec.md).
//
// This example runs on one thread, so it raises the flag before the
// statement starts: the statement ends at its first poll. A real host
// raises it from another thread while the statement runs.
import init, { RelateDb } from "./relate.js";

await init();
const db = new RelateDb();
db.execute("UNWIND range(1, 300) AS i CREATE (:N {i: i})", null);

// A browser page needs cross-origin isolation (COOP and COEP headers) to
// construct a SharedArrayBuffer; Node, Deno and Bun do not.
const flag = new Int32Array(new SharedArrayBuffer(4));
db.setCancelSignal(flag);

Atomics.store(flag, 0, 1);
const slow = JSON.parse(
  db.execute("MATCH (a:N), (b:N), (c:N), (d:N) RETURN count(*) AS n", null),
);
if (typeof slow.error !== "string" || !slow.error.includes("cancelled")) {
  throw new Error("the raised flag ends the statement: " + JSON.stringify(slow));
}

// The engine only reads the flag: the host clears it after execute settles.
Atomics.store(flag, 0, 0);
const count = JSON.parse(db.execute("MATCH (n:N) RETURN count(n) AS c", null));
if (count.rows[0].c !== 300) {
  throw new Error("the data survived the cancel: " + JSON.stringify(count));
}

// Only an Int32Array over a SharedArrayBuffer is accepted; a plain buffer
// is never written while the statement runs, so it is refused.
let refused = false;
try {
  db.setCancelSignal(new Int32Array(4));
} catch (e) {
  refused = String(e).includes("SharedArrayBuffer");
}
if (!refused) {
  throw new Error("a non-shared buffer is refused");
}

// null clears the registration.
db.setCancelSignal(null);
