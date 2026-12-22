// Handle lifecycle (the ABI's ownership rules, ADR-0502): close()
// releases a handle — idempotent, every method after it refuses with
// ClosedError — and is the one way a file store becomes reopenable in
// this process. The Go client's close_test.go is the sibling suite;
// test.js requires this file so the CI lane's `node test.js` runs it.
"use strict";

const { Database, ClosedError, SyncRefusalError, RelateError } = require("./index");
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");

/// The refusal contract in one spelling, invocation and shape both: run
/// the call, expect the typed refusal, and pin it — the type is the
/// discrimination, the facts carry no engine classification (errors.js),
/// and the message is part of the contract.
function assertRefusal(call, Type, message) {
  let err = null;
  try {
    call();
  } catch (e) {
    err = e;
  }
  assert.ok(err, `expected a ${Type.name}`);
  assert.ok(err instanceof Type, `${Type.name}, got ${err}`);
  assert.ok(err instanceof RelateError, `${Type.name} is a RelateError`);
  assert.strictEqual(err.name, Type.name);
  assert.strictEqual(err.message, message);
  assert.strictEqual(err.code, null);
  assert.strictEqual(err.gqlStatus, null);
  assert.strictEqual(err.stage, null);
  assert.strictEqual(err.kind, null);
  assert.strictEqual(err.retryable, false);
}

// close() is the one way a file store becomes reopenable in this
// process: write, close every handle, reopen, read back — the
// migration-in-one-process shape.
{
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "relate-close-"));
  const store = path.join(dir, "friends");
  const db = Database.open(store);
  const conn = db.connect();
  conn.query("CREATE (:Person {name: 'Ada'})");
  conn.close();
  db.close();
  const reopened = Database.open(store);
  const name = reopened.connect().query("MATCH (p:Person) RETURN p.name AS name").single().name;
  assert.strictEqual(name, "Ada");
  reopened.close();
  fs.rmSync(dir, { recursive: true, force: true });
}

// Idempotent on both handles, and every method but close() itself on a
// closed handle refuses with ClosedError.
{
  const db = Database.open(":memory:");
  const conn = db.connect();
  conn.close();
  conn.close(); // idempotent
  db.close();
  db.close(); // idempotent
  for (const call of [
    () => db.connect(),
    () => db.checkpoint(),
    () => conn.query("RETURN 1 AS n"),
    () => conn.begin(),
    () => conn.commit(),
    () => conn.rollback(),
    () => conn.setNamespace("neo4j"),
    () => conn.setStatementTimeout(1),
  ]) {
    assert.throws(call, (e) => e instanceof ClosedError);
  }
  // ClosedError is a RelateError with the refusal shape: no engine
  // classification, never retriable — the loop terminator beside
  // `retryable`.
  assertRefusal(() => conn.query("RETURN 1 AS n"), ClosedError, "connection is closed");
  assertRefusal(() => db.checkpoint(), ClosedError, "database is closed");
}

// Closing a connection rolls its open transaction back (the engine's
// behavior on disconnect).
{
  const db = Database.open(":memory:");
  const tx = db.connect();
  const watcher = db.connect();
  tx.begin();
  tx.query("CREATE (:RolledBack)");
  tx.close();
  assert.strictEqual(
    watcher.query("MATCH (n:RolledBack) RETURN count(n) AS n").single().n,
    0
  );
}

// A live connection holds the engine: it keeps answering after the
// database handle closed, and the store reopens once it disconnects.
{
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "relate-close-"));
  const store = path.join(dir, "held");
  const db = Database.open(store);
  const conn = db.connect();
  conn.query("CREATE (:Kept)");
  db.close();
  assert.strictEqual(conn.query("MATCH (n:Kept) RETURN count(n) AS n").single().n, 1);
  conn.close();
  const reopened = Database.open(store);
  assert.strictEqual(
    reopened.connect().query("MATCH (n:Kept) RETURN count(n) AS n").single().n,
    1
  );
  reopened.close();
  fs.rmSync(dir, { recursive: true, force: true });
}

// The async half: close() follows the same sync-call policy against
// in-flight async queries, and a call accepted before close rejects
// through the guard inside the queued task.
async function closeAsyncSuite() {
  const db = Database.open(":memory:");
  const conn = db.connect();
  conn.query("CREATE (:Async {n: 1})");

  // close() refuses while an async query is in flight, then frees the
  // handle once the flight lands (the settled query's result is
  // unaffected). The one `await Promise.resolve()` is load-bearing: it
  // lets the serial executor start the queued task, so the in-flight
  // window is open when close() runs — delete it and the test fails
  // through the wrong path (close not refusing; the queued task hitting
  // the closed-handle guard instead).
  const inFlight = conn.queryAsync("UNWIND range(1, 500000) AS i RETURN count(i) AS n");
  await Promise.resolve();
  // The refusal is typed — SyncRefusalError, a RelateError with no
  // engine classification, caught with instanceof like ClosedError.
  assertRefusal(
    () => conn.close(),
    SyncRefusalError,
    "a synchronous close cannot start while an async query is in flight on this connection"
  );
  const settled = await inFlight;
  assert.strictEqual(settled.single().n, 500000);
  conn.close();

  // The async form refuses on a closed handle immediately...
  assert.throws(() => conn.queryAsync("RETURN 1 AS n"), (e) => e instanceof ClosedError);

  // ...and a call accepted before close — still queued, not yet in
  // flight, so close() does not refuse — rejects with the same
  // ClosedError once its task starts: the guard inside _callAsync,
  // never a NULL handed to the engine.
  const pending = db.connect();
  const queuedCall = pending.queryAsync("RETURN 1 AS n");
  pending.close();
  await assert.rejects(queuedCall, (e) => e instanceof ClosedError);

  // Database#close is idempotent (a second call is a no-op).
  db.close();
  db.close();
}

closeAsyncSuite().catch((e) => {
  console.error(e);
  process.exit(1);
});

// Doc example for close and the closed-handle refusals.
require("../../docs/api/javascript/examples/lifecycle.js");

console.log("close ok");
