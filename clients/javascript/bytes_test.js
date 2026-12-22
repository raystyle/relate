// Byte arrays (ADR-0915) through the client: a Uint8Array (or Buffer) binds
// the engine's byte array, a result value holding one decodes to a
// Uint8Array, and it stores as a node property. test.js requires this file
// so the CI lane's `node test.js` runs it with the rest (the close_test.js
// pattern).
"use strict";

const { Database } = require("./index");
const assert = require("assert");

const db = Database.open(":memory:");
const conn = db.connect();

// Round trip, interior zero and every byte value included.
const all = Uint8Array.from({ length: 256 }, (_, i) => i);
const back = conn.query("RETURN $b AS b", { b: all }).rows[0].b;
assert.ok(back instanceof Uint8Array);
assert.deepStrictEqual(Array.from(back), Array.from(all));

// A Buffer (and a view into a larger buffer) binds exactly its own bytes.
const big = Buffer.from([9, 8, 7, 6, 5]);
const view = big.subarray(1, 4);
assert.deepStrictEqual(
  Array.from(conn.query("RETURN $b AS b", { b: view }).rows[0].b),
  [8, 7, 6]
);

// The empty array crosses as an empty array.
const empty = conn.query("RETURN $b AS b", { b: new Uint8Array(0) }).rows[0].b;
assert.ok(empty instanceof Uint8Array);
assert.strictEqual(empty.length, 0);

// It stores as a node property and reads back; a list holding one refuses.
conn.query("CREATE (:Blob {b: $b, e: $e})", { b: Buffer.from([0, 255]), e: new Uint8Array(0) });
const row = conn.query("MATCH (n:Blob) RETURN n.b AS b, n.e AS e").rows[0];
assert.deepStrictEqual(Array.from(row.b), [0, 255]);
assert.strictEqual(row.e.length, 0);
assert.throws(
  () => conn.query("CREATE (:Blob {bs: [$b]})", { b: Buffer.from([1]) }),
  /Collections containing collections/
);
console.log("bytes_test ok");
