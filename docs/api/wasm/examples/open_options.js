// Engine knobs as an options object: a wasm host has no process
// environment, so the page passes what other surfaces read from
// RELATE_* variables as the third argument of `new RelateDb` (and the
// fourth of RelateDb.open). Assumes relate.js and relate_bg.wasm are next
// to this file (see docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();

const bound = (db) =>
  JSON.parse(db.execute("MATCH (a)-[*1..700]->(b) RETURN count(*) AS c", null));

// The default ceiling is 500 hops: a 700-hop bound is refused at admission.
const refused = bound(new RelateDb());
if (typeof refused.error !== "string" || !refused.error.includes("traversal")) {
  throw new Error("expected the default depth refusal: " + JSON.stringify(refused));
}

// Raised through the options object, the same statement runs.
const raised = bound(new RelateDb(false, undefined, { maxTraversalDepth: 800 }));
if (raised.error !== null) {
  throw new Error("expected the raised depth to admit: " + JSON.stringify(raised));
}

// An unknown key fails the construction, naming it.
let threw = false;
try {
  new RelateDb(false, undefined, { maxTraversalDept: 800 });
} catch (err) {
  threw = String(err).includes("maxTraversalDept");
}
if (!threw) {
  throw new Error("expected an unknown-key refusal");
}
