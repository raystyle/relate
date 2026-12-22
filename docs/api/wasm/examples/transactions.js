// Group statements in one explicit transaction (ADR-0028, ADR-0775).
// begin/commit/rollback are the surface's transaction methods — the same
// trio the Python package and the C ABI expose; BEGIN/COMMIT/ROLLBACK as
// Cypher are parse errors (ADR-0028 §8). Assumes relate.js and
// relate_bg.wasm are next to this file (see docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();
const db = new RelateDb();
db.execute("CREATE (:I {id: 1, closed: false})", null);

// The what-if: set a value, read it back inside the transaction, put it
// back — one unit, no compensating write. Reads see the transaction's
// own writes; nothing is durable until commit.
db.begin();
db.execute("MATCH (i:I) SET i.closed = true", null);
const seen = JSON.parse(db.execute("MATCH (i:I) RETURN i.closed AS closed", null));
if (seen.rows[0].closed !== true) {
  throw new Error("the transaction's own write is visible inside it: " + JSON.stringify(seen));
}
db.rollback();
const after = JSON.parse(db.execute("MATCH (i:I) RETURN i.closed AS closed", null));
if (after.rows[0].closed !== false) {
  throw new Error("the rollback discarded the write: " + JSON.stringify(after));
}

// A committed transaction keeps its writes; commit returns the store's
// bookmark (relate:<n>) — undefined when it committed nothing.
db.begin();
db.execute("MATCH (i:I {id: 1}) SET i.closed = true", null);
const bookmark = db.commit();
if (typeof bookmark !== "string" || !bookmark.startsWith("relate:")) {
  throw new Error("commit returns the bookmark string, got: " + bookmark);
}
const kept = JSON.parse(db.execute("MATCH (i:I) RETURN i.closed AS closed", null));
if (kept.rows[0].closed !== true) {
  throw new Error("the commit kept the write: " + JSON.stringify(kept));
}

db.begin();
if (db.commit() !== undefined) {
  throw new Error("an empty transaction commits nothing: no bookmark");
}

// The lifecycle refusals throw with the engine's authored text.
let refused = false;
try {
  db.commit();
} catch (e) {
  refused = String(e).includes("no transaction");
}
if (!refused) {
  throw new Error("commit without a transaction names it");
}
