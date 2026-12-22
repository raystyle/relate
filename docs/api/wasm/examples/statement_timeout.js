// Bound a statement with a deadline (ADR-0815). setStatementTimeout(ms)
// ends a long statement with a "timed out" error envelope and leaves the
// database usable — no worker to terminate, no graph to reload. Assumes
// relate.js and relate_bg.wasm are next to this file (see
// docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();
const db = new RelateDb();
db.execute("UNWIND range(1, 300) AS i CREATE (:N {i: i})", null);

// A four-way cross product counts 8.1 billion combinations: far past 100 ms.
db.setStatementTimeout(100);
const started = Date.now();
const slow = JSON.parse(
  db.execute("MATCH (a:N), (b:N), (c:N), (d:N) RETURN count(*) AS n", null),
);
if (typeof slow.error !== "string" || !slow.error.includes("timed out")) {
  throw new Error("the bounded statement ends with a timeout: " + JSON.stringify(slow));
}
if (Date.now() - started > 10000) {
  throw new Error("the deadline ends the statement promptly");
}

// The handle keeps its data. 0 or undefined clears the bound.
db.setStatementTimeout(undefined);
const count = JSON.parse(db.execute("MATCH (n:N) RETURN count(n) AS c", null));
if (count.rows[0].c !== 300) {
  throw new Error("the data survived the timeout: " + JSON.stringify(count));
}
