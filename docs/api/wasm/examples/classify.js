// Statement classification without execution (ADR-0773): classify plans
// the statement as sent — parameters bound, nothing executed — and its
// envelope carries `queryType` beside the plan and notifications. Assumes
// relate.js and relate_bg.wasm are next to this file (as
// scripts/build-wasm.sh emits them into surfaces/relate-wasm/pkg/; see
// docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();
const db = new RelateDb();

// A PROFILE-wrapped write classifies "w" and never executes.
const write = JSON.parse(db.classify("PROFILE CREATE (n:Person)", null));
if (write.queryType !== "w" || !write.plan) {
  throw new Error("unexpected classification: " + JSON.stringify(write));
}
const count = JSON.parse(db.execute("MATCH (n:Person) RETURN count(n) AS c", null));
if (count.rows[0].c !== 0) {
  throw new Error("classification executed something: " + JSON.stringify(count));
}

// A syntax error echoes the caller's own statement — the same text
// execute reports, no EXPLAIN prefix.
const classified = JSON.parse(db.classify("MATCH (n RETURN n", null));
const ran = JSON.parse(db.execute("MATCH (n RETURN n", null));
if (classified.error !== ran.error || classified.error.includes("EXPLAIN")) {
  throw new Error("the echo must be the caller's own: " + classified.error);
}

// Parameters bind, so the classification's plan is the run's.
const withParams = JSON.parse(
  db.classify("MATCH (n:Person {name: $name}) RETURN n", JSON.stringify({ name: "Ada" }))
);
if (withParams.queryType !== "r") {
  throw new Error("parameters must bind: " + JSON.stringify(withParams));
}

console.log("classify ok: queryType as sent, plan bound, nothing executed");
