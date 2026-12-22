// Statement classification without execution (ADR-0773): classify /
// classifyAsync plan the statement as sent — parameters bound, nothing
// executed — and answer the EXPLAIN run's result. The three invariants
// every client surface pins, in their own suite file (the Python,
// Swift and FFI surfaces file theirs the same way); test.js requires
// this file so the CI lane's `node test.js` runs it, and its asyncSuite
// awaits the async half.
"use strict";

const { Database, RelateError } = require("./index");
const assert = require("assert");

// Invariant 1: a PROFILE-wrapped write answers "w" and creates nothing —
// the bare write too. Fresh db so MATCH really pins "classification
// executed nothing".
const classDb = Database.open(":memory:");
const classConn = classDb.connect();
for (const src of ["CREATE (n:Person)", "PROFILE CREATE (n:Person)"]) {
  const classified = classConn.classify(src);
  assert.strictEqual(classified.queryType, "w", src);
  assert.strictEqual(classified.writeRouted, true, src);
  assert.strictEqual(classified.consume().writeRouted, true, src);
  assert.ok(classified.plan, "the plan rides the result");
  assert.deepStrictEqual(classified.rows, []);
}
assert.strictEqual(classConn.query("MATCH (n:Person) RETURN count(n) AS c").rows[0].c, 0);
// A read classifies "r" and carries the plan-time notifications.
const classifiedRead = classConn.classify("MATCH (a:Person), (b:City) RETURN a, b");
assert.strictEqual(classifiedRead.queryType, "r");
assert.strictEqual(classifiedRead.writeRouted, false);
// ADR-0937: dead writes and read-only LOAD CSV report queryType "r" while
// staying writeRouted.
for (const src of [
  "MATCH (n) WHERE false CREATE (:Zed)",
  "LOAD CSV FROM 'file:///x.csv' AS r RETURN r",
]) {
  const classified = classConn.classify(src);
  assert.strictEqual(classified.queryType, "r", src);
  assert.strictEqual(classified.writeRouted, true, src);
  assert.strictEqual(classified.consume().writeRouted, true, src);
}
assert.ok(
  classifiedRead.notifications.some((n) => n.code === "Neo.ClientNotification.Statement.CartesianProduct"),
  "the cartesian MATCH warns at plan time"
);
// Invariant 2: a syntax error echoes the caller's own statement — the same
// text query() reports, no injected EXPLAIN prefix.
let classifyError = null;
try {
  classConn.classify("MATCH (n RETURN n");
} catch (e) {
  classifyError = e;
}
let runError = null;
try {
  classConn.query("MATCH (n RETURN n");
} catch (e) {
  runError = e;
}
assert.ok(classifyError && runError, "both forms throw");
assert.strictEqual(classifyError.message, runError.message);
assert.ok(!classifyError.message.includes("EXPLAIN"), "no injected prefix");
// Invariant 3: parameters bind, so the classification's plan is the run's.
const withParams = classConn.classify("MATCH (n:Person {name: $name}) RETURN n", { name: "Ada" });
assert.strictEqual(withParams.queryType, "r");
assert.deepStrictEqual(
  withParams.plan,
  classConn.query("EXPLAIN MATCH (n:Person {name: $name}) RETURN n", { name: "Ada" }).plan
);
// The tagged-template form lowers like query's.
assert.strictEqual(classConn.classify`RETURN ${1} AS n`.queryType, "r");

console.log("classify ok");

/// The async half, awaited from test.js's asyncSuite: the same
/// classification, resolved — and nothing executed.
async function classifyAsyncSuite() {
  const db = Database.open(":memory:");
  const conn = db.connect();
  const classified = await conn.classifyAsync("PROFILE CREATE (n:AsyncClassified)");
  assert.strictEqual(classified.queryType, "w");
  assert.strictEqual(conn.query("MATCH (n:AsyncClassified) RETURN count(n) AS c").single().c, 0);
  // The syntax-error echo, typed and byte-identical to the plain run's
  // rejection (the sync half's invariant over the worker-thread channel).
  const rejectionOf = async (p) => {
    try {
      await p;
    } catch (e) {
      return e;
    }
    throw new Error("must reject");
  };
  const classified2 = await rejectionOf(conn.classifyAsync("MATCH (n RETURN n"));
  const ran = await rejectionOf(conn.queryAsync("MATCH (n RETURN n"));
  assert.ok(classified2 instanceof RelateError && ran instanceof RelateError, "typed rejections");
  assert.strictEqual(classified2.message, ran.message, "the plain run's own text");
  assert.ok(!classified2.message.includes("EXPLAIN"), "no injected prefix");
  console.log("classify async ok");
}

module.exports = { classifyAsyncSuite };
