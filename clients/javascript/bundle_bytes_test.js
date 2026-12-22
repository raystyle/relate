// The bundle-bytes grammars (ADR-0835) through the client: openBytes and
// cloneFromBytes wrap the C ABI's two entry points — the same contract the
// FFI suite pins at the boundary, asserted here one layer higher.
// test.js requires this file so the CI lane's `node test.js` runs it with
// the rest (the close_test.js pattern).
"use strict";

const { Database, RelateError, ClosedError } = require("./index");
const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");

/// The refusal contract in one spelling: the typed RelateError, the
/// engine's own classification (kind — the branching decision, errors.js),
/// and the message part — the three facts the FFI suite pins at the
/// boundary. The message is matched by part, never in full: the text is
/// the engine's to evolve, the kind and the shape are the client's.
function assertRelateError(call, kind, messagePart) {
  let err = null;
  try {
    call();
  } catch (e) {
    err = e;
  }
  assert.ok(err, `expected a RelateError containing ${JSON.stringify(messagePart)}`);
  assert.ok(err instanceof RelateError, `RelateError, got ${err}`);
  assert.strictEqual(err.kind, kind);
  assert.ok(
    err.message.includes(messagePart),
    `message ${JSON.stringify(err.message)} does not contain ${JSON.stringify(messagePart)}`
  );
}

/// Bytes of a `.rl` bundle holding one `:Seed` node with its commit still
/// in the WAL tail — read before the handles close, so it is there
/// whatever closing does (the FFI suite's same construction): an open
/// from these bytes answers the node only by replaying the tail, exactly
/// as a `.rl` path open does.
function seedBundleBytes(dir) {
  const bundle = path.join(dir, "seeded.rl");
  const db = Database.open(bundle);
  const conn = db.connect();
  conn.query("CREATE (:Seed {name: 'ada'})");
  const bytes = fs.readFileSync(bundle);
  conn.close();
  db.close();
  return bytes;
}

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "relate-bundle-bytes-"));
const bytes = seedBundleBytes(dir);

// The ephemeral grammar: the view answers the bundle's rows and refuses
// writes and checkpoints exactly like open(uri, { readOnly: true }) — the
// write a statement failure riding the result, the checkpoint a call
// failure on its own error channel, both the engine's read-only refusal.
{
  const view = Database.openBytes(bytes);
  const conn = view.connect();
  assert.strictEqual(conn.query("MATCH (n:Seed) RETURN count(n) AS n").single().n, 1);
  assertRelateError(
    () => conn.query("CREATE (:Nope)"),
    "WriteOnReadOnlyAccessDatabase",
    "read-only"
  );
  assertRelateError(() => view.checkpoint(), "WriteOnReadOnlyAccessDatabase", "read-only");
  // The view is an ordinary Database handle: a second view of the same
  // bytes is open at once (a bytes open holds no lock — there is no file
  // to lock), and every method but close() after close() refuses with
  // ClosedError.
  const second = Database.openBytes(bytes);
  const secondConn = second.connect();
  assert.strictEqual(
    secondConn.query("MATCH (n:Seed) RETURN count(n) AS n").single().n,
    1
  );
  secondConn.close();
  second.close();
  conn.close();
  view.close();
  assert.throws(() => view.connect(), (e) => e instanceof ClosedError);
  view.close(); // idempotent
}

// The argument rule: a Uint8Array — a Buffer is one, an offset view into a
// larger buffer included — and anything else refuses with a TypeError (the
// params builder's convention), never a koffi marshalling guess.
{
  for (const bad of ["not bytes", [1, 2, 3], bytes.buffer, null, undefined]) {
    assert.throws(() => Database.openBytes(bad), TypeError);
    assert.throws(() => Database.cloneFromBytes(bad, path.join(dir, "x")), TypeError);
  }
  const exact = /takes a Uint8Array \(the \.rl bundle's bytes\)/;
  assert.throws(() => Database.openBytes("not bytes"), exact);
  assert.throws(() => Database.cloneFromBytes(null, path.join(dir, "x")), exact);
  // A plain (non-Buffer) Uint8Array and a view at a byte offset both open:
  // the pointer and its byte length cross together, so the view's own
  // start and length are what the engine reads.
  const plain = new Uint8Array(bytes.byteLength);
  plain.set(bytes);
  const padded = Buffer.alloc(bytes.byteLength + 8);
  bytes.copy(padded, 8);
  const offsetView = new Uint8Array(padded.buffer, padded.byteOffset + 8, bytes.byteLength);
  for (const buf of [plain, offsetView]) {
    const opened = Database.openBytes(buf);
    const openedConn = opened.connect();
    assert.strictEqual(
      openedConn.query("MATCH (n:Seed) RETURN count(n) AS n").single().n,
      1
    );
    openedConn.close();
    opened.close();
  }
}

// The engine's refusals — typed errors through the client's one error
// shape, never an empty database: malformed bytes, the empty buffer, and
// the clone's destination rules. A refused source never leaves a
// destination behind, and a taken destination is refused, not adopted.
{
  const notABundle = Buffer.from("not a bundle");
  assertRelateError(() => Database.openBytes(notABundle), "StorageError", "not a Relate .rl bundle");
  assertRelateError(() => Database.openBytes(new Uint8Array(0)), "StorageError", "existing database");
  const fresh = path.join(dir, "fresh");
  assertRelateError(
    () => Database.cloneFromBytes(notABundle, fresh),
    "StorageError",
    "not a Relate .rl bundle"
  );
  assert.ok(!fs.existsSync(fresh), "a refused clone never creates the destination");
  assertRelateError(
    () => Database.cloneFromBytes(bytes, ":memory:"),
    "StorageError",
    "clone destination must be"
  );
  const taken = path.join(dir, "taken");
  fs.writeFileSync(taken, "taken");
  // ADR-0890 decision 3: the exclusive-create refusal keeps its message
  // text and gains the typed kind the bare create-only open reports.
  assertRelateError(() => Database.cloneFromBytes(bytes, taken), "StoreAlreadyExists", "already exists");
  assert.strictEqual(
    fs.readFileSync(taken, "utf8"),
    "taken",
    "the existing destination is refused, not adopted"
  );
  // A NULL destination is the ABI's refused call (koffi maps null to
  // NULL): the boundary's own message on the internal stage.
  assertRelateError(() => Database.cloneFromBytes(bytes, null), "InternalError", "null pointer");
  assertRelateError(
    () => Database.cloneFromBytes(bytes, undefined),
    "InternalError",
    "null pointer"
  );
}

// The durable-target grammar: both destination forms are writable stores
// carrying the source rows — a Native directory and a `.rl` bundle, by the
// destination's suffix. The call returns no handle; open(dest) afterwards.
{
  for (const dest of [path.join(dir, "clone"), path.join(dir, "clone.rl")]) {
    Database.cloneFromBytes(bytes, dest);
    const db = Database.open(dest);
    const conn = db.connect();
    assert.strictEqual(
      conn.query("MATCH (n:Seed) RETURN count(n) AS n").single().n,
      1,
      `the source rows answer through ${dest}`
    );
    assert.strictEqual(
      conn.query("CREATE (:Grown)").stats.nodes_created,
      1,
      `${dest} is writable`
    );
    conn.close();
    db.close();
  }
}

// Doc example for the bundle-bytes grammars.
require("../../docs/api/javascript/examples/bundle_bytes.js");

console.log("bundle bytes ok");
