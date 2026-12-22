// concurrentLogicalWorkspaceLimit on the WASM engine: statements run under the
// limit (admission once read std's Instant, which panics on wasm32 and trapped
// the instance on the first statement), and one that exceeds it fails with the
// engine's typed "resource limit exceeded" error envelope, not a trap — the
// handle stays usable. Needs the built bundle:
// node --test surfaces/relate-wasm/tests/workspace-limit.test.mjs
// (env RELATE_WASM_PKG overrides the bundle directory).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const repo = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
const pkg = resolve(process.env.RELATE_WASM_PKG ?? join(repo, "surfaces/relate-wasm/pkg"));
const wasm = await import(pathToFileURL(join(pkg, "relate.js")).href);
const exports = wasm.initSync({ module: readFileSync(join(pkg, "relate_bg.wasm")) });
// The bundle's own envelope decoder (64-bit integers stay exact), not a bare JSON.parse.
const { parseEnvelope } = await import(pathToFileURL(join(pkg, "envelope.js")).href);

const LIMIT = 64 * 1024 * 1024;
const newDb = () => new wasm.RelateDb(false, undefined, { concurrentLogicalWorkspaceLimit: LIMIT });
const run = (db, q) => parseEnvelope(db.execute(q));

test("statements run under a workspace limit", () => {
  const db = newDb();
  assert.deepEqual(run(db, "RETURN 1 AS n").rows, [{ n: 1 }]);
  assert.equal(run(db, "UNWIND range(1, 10) AS i CREATE (:N {id: i})").error, null);
  assert.deepEqual(run(db, "MATCH (n:N) RETURN count(n) AS c").rows, [{ c: 10 }]);
});

test("a statement past the limit fails cleanly and the handle stays usable", () => {
  const db = newDb();
  assert.equal(run(db, "UNWIND range(1, 3000) AS i CREATE (:N {id: i})").error, null);
  assert.equal(run(db, "CREATE INDEX n_id FOR (n:N) ON (n.id)").error, null);
  // Fibonacci-offset fan-out of 12 over 3000 nodes: a 6-hop trail walk
  // collected into one list is millions of rows, far past 64 MiB.
  const edges = run(
    db,
    "UNWIND range(1, 2999) AS i UNWIND [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233] AS d " +
      "WITH i, i + d AS j WHERE j <= 3000 " +
      "MATCH (a:N {id: i}), (b:N {id: j}) CREATE (a)-[:R]->(b)",
  );
  assert.equal(edges.error, null);
  const refused = run(db, "MATCH (a:N {id: 1})-[:R*6]->(b) RETURN collect(b.id) AS ids");
  assert.match(refused.error, /resource limit exceeded: concurrent-logical-workspace-limit/);
  // No trap: the same handle answers, and the data is intact.
  assert.deepEqual(run(db, "MATCH (n:N) RETURN count(n) AS c").rows, [{ c: 3000 }]);
});

test("a result whose wire text would pass the limit is refused, in bounded memory (ADR-0950)", () => {
  // 3M one-column rows: a 41 MB answer that took ~2 GB of linear memory before
  // the text was streamed and charged, and was never refused.
  const db = new wasm.RelateDb(false, undefined, { concurrentLogicalWorkspaceLimit: 256 * 1024 * 1024 });
  const refused = run(db, "UNWIND range(1, 3000000) AS i RETURN i");
  assert.match(refused.error, /resource limit exceeded: concurrent-logical-workspace-limit/);
  assert.deepEqual(refused.rows, []);
  assert.ok(
    exports.memory.buffer.byteLength < 1024 * 1024 * 1024,
    `linear memory ${exports.memory.buffer.byteLength} stays under 1 GiB`,
  );
  // The handle answers, with and without rows.
  assert.deepEqual(run(db, "RETURN 1 AS n").rows, [{ n: 1 }]);
  assert.deepEqual(run(db, "UNWIND range(1, 1000) AS i RETURN count(i) AS c").rows, [{ c: 1000 }]);
});

// ADR-0975: the wasm32 physical memory backstop bounds the REAL live bytes a
// statement adds (configured concurrentLogicalWorkspaceLimit, or 512 MiB
// default when unconfigured) plus a 1.5 GiB linear-memory backstop, polled at
// the existing 1,024-tick cancellation boundary so shapes the logical meter
// undercounts (variable-length trail walks) fail with a typed error envelope
// instead of trapping.
const MIB = 1024 * 1024;

// 3000 nodes, fan-out 12: a 6-hop trail walk from node 1 is ~3M trails.
const trailGraph = (limitMiB) => {
  const options = limitMiB === undefined ? undefined : { concurrentLogicalWorkspaceLimit: limitMiB * MIB };
  const db = new wasm.RelateDb(false, undefined, options);
  assert.equal(run(db, "UNWIND range(1, 3000) AS i CREATE (:N {id: i})").error, null);
  assert.equal(run(db, "CREATE INDEX n_id FOR (n:N) ON (n.id)").error, null);
  const edges = run(
    db,
    "UNWIND range(1, 2999) AS i UNWIND [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233] AS d " +
      "WITH i, i + d AS j WHERE j <= 3000 " +
      "MATCH (a:N {id: i}), (b:N {id: j}) CREATE (a)-[:R]->(b)",
  );
  assert.equal(edges.error, null);
  return db;
};

test("a variable-length result outgrowing the limit is refused near the ceiling (ADR-0975)", () => {
  const db = trailGraph(256);
  const before = exports.memory.buffer.byteLength;
  const refused = run(db, "MATCH (a:N {id: 1})-[:R*6]->(b) RETURN b.id AS id");
  assert.match(refused.error, /resource limit exceeded: concurrent-logical-workspace-limit/);
  const grown = exports.memory.buffer.byteLength - before;
  // Without the backstop this shape took ~2 GB before any refusal. The bound is
  // the ceiling plus one container doubling, not the estimator's error.
  assert.ok(grown < 700 * MIB, `linear memory grew ${(grown / MIB).toFixed(0)} MiB under a 256 MiB limit`);
  // The handle answers, reads and writes, after the refusal.
  assert.deepEqual(run(db, "MATCH (n:N) RETURN count(n) AS c").rows, [{ c: 3000 }]);
  assert.equal(run(db, "CREATE (:N {id: 3001})").error, null);
});

test("the physical backstop bounds real bytes the logical meter undercounts (ADR-0975)", () => {
  // 249k trails: ~30 MB by the workspace meter, ~155 MB for real. A 64 MiB
  // limit never refused it before.
  const db = trailGraph(64);
  const refused = run(db, "MATCH (a:N {id: 1})-[:R*5]->(b) RETURN b.id AS id");
  assert.match(refused.error, /resource limit exceeded: concurrent-logical-workspace-limit/);
  assert.deepEqual(run(db, "RETURN 1 AS n").rows, [{ n: 1 }]);
});

test("statements well inside the limit succeed on configured and unconfigured handles (ADR-0975)", () => {
  const configured = trailGraph(256);
  assert.equal(run(configured, "MATCH (a:N {id: 1})-[:R*3]->(b) RETURN count(b) AS c").error, null);
  const unconfigured = new wasm.RelateDb();
  assert.equal(run(unconfigured, "UNWIND range(1, 200000) AS i RETURN count(i) AS c").error, null);
});

test("an unconfigured handle refuses a runaway expansion under the 512 MiB default without trapping (ADR-0975)", () => {
  const db = trailGraph(undefined);
  const refused = run(db, "MATCH (a:N {id: 1})-[:R*6]->(b) RETURN b.id AS id");
  assert.match(
    refused.error,
    /resource limit exceeded: (wasm-default-memory-limit|wasm-linear-memory-limit)/,
  );
  assert.deepEqual(run(db, "MATCH (n:N) RETURN count(n) AS c").rows, [{ c: 3000 }]);
});
