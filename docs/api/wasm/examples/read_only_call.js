// One statement read-only on a writable handle (ADR-0816): the host shares
// a writable RelateDb with its page and promises its own statements never
// write. Assumes relate.js and relate_bg.wasm are next to this file (see
// docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();

const db = new RelateDb(); // writable
const run = (q, params = null, options = undefined) =>
  JSON.parse(db.execute(q, params, options));

run("CREATE (:Item {id: 1})");

// A write is refused: an error in the envelope, no counters, no effect.
const refused = run("CREATE (:Item {id: 2})", null, { readOnly: true });
if (typeof refused.error !== "string" || !refused.error.includes("read access mode")) {
  throw new Error("expected the access-mode refusal: " + JSON.stringify(refused));
}

// A write built from parameters is refused the same way.
const viaParams = run("UNWIND $ids AS i CREATE (:Item {id: i})", '{"ids":[3,4]}', { readOnly: true });
if (typeof viaParams.error !== "string" || !viaParams.error.includes("read access mode")) {
  throw new Error("expected the access-mode refusal for a parameterised write: " + JSON.stringify(viaParams));
}

// Reads run, and the handle is writable again on the next plain call.
const read = run("MATCH (i:Item) RETURN count(i) AS c", null, { readOnly: true });
if (read.error !== null || read.rows[0].c !== 1) {
  throw new Error("expected one Item and no error: " + JSON.stringify(read));
}
const wrote = run("CREATE (:Item {id: 5})");
if (wrote.error !== null) {
  throw new Error("expected the handle to write again: " + JSON.stringify(wrote));
}

// An unknown key is an error envelope; the statement does not run.
const bad = run("CREATE (:Item {id: 6})", null, { readonly: true });
if (typeof bad.error !== "string" || !bad.error.includes("readonly")) {
  throw new Error("expected an unknown-key error: " + JSON.stringify(bad));
}
const total = run("MATCH (i:Item) RETURN count(i) AS c");
if (total.error !== null || total.rows[0].c !== 2) {
  throw new Error("expected 2 Items: " + JSON.stringify(total));
}
