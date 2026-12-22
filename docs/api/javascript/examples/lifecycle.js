const { Database, ClosedError } = require("@relate/relate");
const fs = require("fs");
const os = require("os");
const path = require("path");

// close() releases a handle (the ABI's ownership rule, mirrored from the
// Go and Java clients) and is the one way a file store becomes
// reopenable in the same process — the shape a migration or a test
// suite that opens many stores needs.
const store = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "relate-lifecycle-")), "friends");

const db = Database.open(store);
const conn = db.connect();
conn.query("CREATE (n:Person {name: 'Ada'})");

// Close the connection first (an open transaction would roll back),
// then the database: the store is checkpointed, released, and ready for
// a new open.
conn.close();
db.close();

// Reopen in the same process and read the data back.
const reopened = Database.open(store);
const reader = reopened.connect();
const name = reader.query("MATCH (p:Person) RETURN p.name AS name").single().name;
if (name !== "Ada") {
  throw new Error("unexpected");
}
reader.close();
reopened.close();

// close() is idempotent, and every method but close() itself on a
// closed handle throws ClosedError — a RelateError with no engine
// classification, the loop terminator beside `retryable`.
try {
  reopened.checkpoint();
  throw new Error("expected ClosedError");
} catch (e) {
  if (!(e instanceof ClosedError)) throw e;
}
reopened.close(); // a second close is a no-op

// A handle garbage-collected without close() is closed by a finalizer —
// a safety net, never a release mechanism: call close().
