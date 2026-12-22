"use strict";

// The connection cancel handle (ADR-0906): its own suite file, required
// from test.js the way access_mode_test.js is. cancel() is repeated until
// the statement's promise settles, because a cancel that lands before the
// statement starts is dropped by design.

const assert = require("assert");
const { Database, RelateError } = require("./index");

const RUNAWAY = "UNWIND range(1, 10000000000) AS i RETURN count(i) AS c";

/// Run `cypher` on the async worker thread and cancel from the main
/// thread every 10 ms until it settles; resolves with the settled outcome.
async function cancelUntilSettled(conn, cypher) {
  let settled = false;
  const run = conn.queryAsync(cypher).then(
    (r) => ({ result: r }),
    (error) => ({ error })
  );
  const timer = setInterval(() => {
    if (!settled) conn.cancel();
  }, 10);
  const outcome = await run;
  settled = true;
  clearInterval(timer);
  return outcome;
}

async function cancelSuite() {
  const db = Database.open(":memory:");
  const conn = db.connect();

  // A running statement ends with the cancellation error; the connection
  // stays usable.
  const { error } = await cancelUntilSettled(conn, RUNAWAY);
  assert.ok(error instanceof RelateError, "the runaway statement rejects");
  assert.strictEqual(
    error.code,
    "Neo.ClientError.Transaction.TransactionTimedOut"
  );
  assert.match(error.message, /query cancelled/);
  assert.strictEqual((await conn.queryAsync("RETURN 1 AS n")).single().n, 1);

  // Between statements a cancel is dropped, never sticky.
  conn.cancel();
  assert.strictEqual((await conn.queryAsync("RETURN 2 AS n")).single().n, 2);

  // Another connection of the same database is untouched by this cancel.
  const other = db.connect();
  conn.cancel();
  assert.strictEqual(other.query("RETURN 3 AS n").single().n, 3);
  other.close();

  // A cancelled statement in an explicit transaction fails the
  // transaction, as a timed-out one does (ADR-0692).
  conn.begin();
  const inTxn = await cancelUntilSettled(conn, RUNAWAY);
  assert.ok(inTxn.error instanceof RelateError);
  conn.rollback();
  assert.strictEqual((await conn.queryAsync("RETURN 4 AS n")).single().n, 4);

  // The documented example runs.
  await require("../../docs/api/javascript/examples/cancel.js");

  // A no-op after close(), twice.
  conn.close();
  conn.cancel();
  conn.cancel();
  db.close();
}

module.exports = { cancelSuite };
