"use strict";

// The async query suite (the koffi async form, ADR-0502): its own file,
// required from test.js the way classify_test.js is, so the CI lane's
// `node test.js` runs it with the rest. The suite opens its own database
// and connection; nothing here depends on test.js's fixtures.

const assert = require("assert");
const { Database, RelateError, SyncRefusalError } = require("./index");
const { classifyAsyncSuite } = require("./classify_test.js");

async function asyncSuite() {
  const db = Database.open(":memory:");
  const conn = db.connect();
  conn.query("CREATE (:Async {n: 1})");

  // The happy path: the same Result, resolved.
  const found = await conn.queryAsync("MATCH (n:Async) RETURN n.n AS n");
  assert.strictEqual(found.single().n, 1);

  // classifyAsync (ADR-0773): the async half of the classify suite.
  await classifyAsyncSuite();

  // THE v1 loss, recovered (LABS-901's sibling): a failing statement's
  // error rides the result handle back from the worker thread, so the
  // rejected promise carries the Neo4j code — v1 read a thread-local slot
  // on the wrong thread and lost it.
  await assert.rejects(
    conn.queryAsync("RETURN 1/0"),
    (e) =>
      e instanceof RelateError &&
      e.code === "Neo.ClientError.Statement.ArithmeticError" &&
      e.gqlStatus === "22G03" &&
      e.stage === "runtime" &&
      e.retryable === false
  );

  // Both call shapes, parameters included: the tag form and the string
  // form with typed values and a lossless int64.
  const tagged = await conn.queryAsync`RETURN ${41} + 1 AS n`;
  assert.strictEqual(tagged.single().n, 42);
  const bound = await conn.queryAsync("RETURN $v AS v", { v: 9007199254740993n });
  assert.strictEqual(bound.single().v, 9007199254740993n);

  // One argument-refusal channel: the text gate and the values' builder
  // refusals both reject the promise — the resolution's errors reject in
  // _dispatchAsync, the builder binds inside the queued task so it never
  // overlaps an in-flight FFI call — an async call never throws
  // synchronously for its arguments.
  await assert.rejects(() => conn.queryAsync(`RETURN '\udcff' AS v`), TypeError);
  await assert.rejects(() => conn.queryAsync("RETURN $v AS v", { v: "a\udcffb" }), TypeError);
  await assert.rejects(() => conn.queryAsync("RETURN $v AS v", { v: ["a\ud800b"] }), TypeError);

  // The serial executor: overlapping awaits on one connection queue —
  // one call at a time is the ABI's connection contract — and every
  // result is its own.
  const queued = await Promise.all([
    conn.queryAsync("RETURN 1 AS n"),
    conn.queryAsync("RETURN 2 AS n"),
    conn.queryAsync("RETURN 3 AS n"),
  ]);
  assert.deepStrictEqual(queued.map((r) => r.single().n), [1, 2, 3]);

  // Overlap across ticks queues too: an in-flight window being open
  // must not refuse a second async call — the serial executor exists
  // to serialize exactly this, so queryAsync never takes the sync-call
  // refusal (CI round F-1-1's regression pin).
  const firstAcrossTicks = conn.queryAsync("RETURN 1 AS n");
  await Promise.resolve(); // the first task enters the in-flight window
  const secondAcrossTicks = await conn.queryAsync("RETURN 2 AS n");
  assert.strictEqual((await firstAcrossTicks).single().n, 1);
  assert.strictEqual(secondAcrossTicks.single().n, 2);

  // Distinct connections need no queue between themselves.
  const other = db.connect();
  const [a, b] = await Promise.all([
    conn.queryAsync("RETURN 'a' AS x"),
    other.queryAsync("RETURN 'b' AS x"),
  ]);
  assert.strictEqual(a.single().x, "a");
  assert.strictEqual(b.single().x, "b");

  // A sync query while an async query is in flight on the same connection
  // refuses definedly (the guard — SyncRefusalError, the typed form), and
  // works again once the flight lands. The window is synchronized, not
  // raced: one microtask hop drains the queued task's start (the window's
  // opening edge — the FFI dispatch) first, and the koffi callback can
  // only be delivered on a later event-loop turn, so the assertions run
  // inside the window however fast the worker finishes the count.
  const inFlight = conn.queryAsync("UNWIND range(1, 500000) AS i RETURN count(i) AS n");
  await Promise.resolve();
  assert.throws(() => conn.query("RETURN 1 AS n"), (e) => e instanceof SyncRefusalError);
  // Every synchronous FFI call on the connection follows the same policy:
  // begin, commit, rollback and setNamespace refuse during the flight too.
  assert.throws(() => conn.begin(), (e) => e instanceof SyncRefusalError);
  assert.throws(() => conn.commit(), (e) => e instanceof SyncRefusalError);
  assert.throws(() => conn.rollback(), (e) => e instanceof SyncRefusalError);
  assert.throws(() => conn.setNamespace("neo4j"), (e) => e instanceof SyncRefusalError);
  await inFlight;
  assert.strictEqual(conn.query("RETURN 1 AS n").single().n, 1);
  conn.setNamespace("neo4j"); // the flight landed: the connection is free again

  // Transactions stay synchronous calls; a commit bookmark reads the same
  // from either form.
  conn.begin();
  conn.query("CREATE (:Async {n: 2})");
  const tx = await conn.queryAsync("MATCH (n:Async) RETURN count(n) AS n");
  assert.strictEqual(tx.single().n, 2);
  assert.ok(/^relate:\d+$/.test(conn.commit()));
}

module.exports = { asyncSuite };
