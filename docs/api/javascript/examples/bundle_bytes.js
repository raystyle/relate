// Open and clone a store from `.rl` bundle bytes (ADR-0835): the two
// grammars over one in-memory source — openBytes for the ephemeral
// read-only view, cloneFromBytes for a durable store. The bytes are the
// exact contents of a `.rl` file — a downloaded artifact, an attachment,
// an in-process buffer — handed to the engine with no temp file, no lock
// and no filesystem touch on the source side. Run from a checkout with
// the FFI library built (or RELATE_LIB set):
// node docs/api/javascript/examples/bundle_bytes.js

const { Database, RelateError } = require("@relate/relate");
const fs = require("fs");
const os = require("os");
const path = require("path");

// Build a `.rl` bundle: a writable single-file store, one commit in its
// WAL tail, read back as bytes while the handles are still live — what a
// download would deliver. The handles close deterministically (the
// connection first), matching lifecycle.js and the C example.
const root = fs.mkdtempSync(path.join(os.tmpdir(), "relate-bundle-bytes-"));
const bundle = path.join(root, "friends.rl");
const writer = Database.open(bundle);
const writerConn = writer.connect();
writerConn.query("CREATE (:Person {name: 'Ada'})");
const bytes = fs.readFileSync(bundle);
writerConn.close();
writer.close();

// Grammar 1 — the ephemeral read-only view: query the bytes directly.
const view = Database.openBytes(bytes);
const reader = view.connect();
const names = reader.query("MATCH (p:Person) RETURN p.name AS name").rows.map((r) => r.name);
console.log(names); // [ 'Ada' ]
try {
  reader.query("CREATE (:Nope)");
} catch (e) {
  if (!(e instanceof RelateError)) throw e;
  console.log(`write refused: ${e.kind}`); // WriteOnReadOnlyAccessDatabase
}
reader.close();
view.close();

// Grammar 2 — the durable target: clone the same bytes into a new
// writable store. The suffix picks the form (".rl" a bundle, anything
// else a directory); the destination must not exist.
const restored = path.join(root, "restored.rl");
Database.cloneFromBytes(bytes, restored);
const db = Database.open(restored);
const conn = db.connect();
const counted = conn.query("MATCH (p:Person) RETURN count(p) AS n").single().n;
if (counted !== 1) {
  throw new Error("unexpected");
}
conn.query("CREATE (:Person {name: 'Grace'})"); // the clone is writable
conn.close();
db.close();
