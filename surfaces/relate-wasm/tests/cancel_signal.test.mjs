// The cross-thread cancel (ADR-0870) against a built bundle: a worker runs a
// long statement, the main thread raises a SharedArrayBuffer flag, and the
// statement ends with "query cancelled" while the database stays usable.
//
// Usage: node --test surfaces/relate-wasm/tests/cancel_signal.test.mjs [PKG_DIR]
//   PKG_DIR  the bundle scripts/build-wasm.sh wrote (default: surfaces/relate-wasm/pkg)
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Worker, isMainThread, parentPort, workerData } from "node:worker_threads";

const here = dirname(fileURLToPath(import.meta.url));
const pkg = resolve(process.env.PKG_DIR ?? join(here, "../pkg"));

const SLOW = "MATCH (a:N), (b:N), (c:N), (d:N) RETURN count(*) AS n";

if (!isMainThread) {
  // The worker owns the database and runs the statements.
  const { initSync, RelateDb } = await import(pathToFileURL(join(pkg, "relate.js")).href);
  initSync({ module: readFileSync(join(pkg, "relate_bg.wasm")) });
  const flag = new Int32Array(workerData.sab);
  const db = new RelateDb();
  db.execute("UNWIND range(1, 300) AS i CREATE (:N {i: i})", null);
  db.setCancelSignal(flag);

  const run = (sql) => {
    const started = Date.now();
    const out = JSON.parse(db.execute(sql, null));
    return { out, ms: Date.now() - started };
  };
  parentPort.postMessage({ kind: "ready" });
  parentPort.once("message", () => {
    const cancelled = run(SLOW);
    Atomics.store(flag, 0, 0); // the host clears once execute has settled
    const after = run("MATCH (n:N) RETURN count(n) AS c");

    // With a timeout also armed, the cause of an external cancel stands.
    db.setStatementTimeout(60000);
    parentPort.postMessage({ kind: "second-ready" });
    parentPort.once("message", () => {
      const withTimeout = run(SLOW);
      Atomics.store(flag, 0, 0);

      // The signal survives a reset: a flag raised before the statement
      // starts ends it at its first check on the fresh handle.
      db.reset();
      db.execute("UNWIND range(1, 300) AS i CREATE (:N {i: i})", null);
      Atomics.store(flag, 0, 1);
      const afterReset = run(SLOW);
      Atomics.store(flag, 0, 0);
      parentPort.postMessage({ kind: "done", cancelled, after, withTimeout, afterReset });
    });
  });
} else {
  test("a flag raised from another thread ends the running statement", async () => {
    const sab = new SharedArrayBuffer(4);
    const flag = new Int32Array(sab);
    const worker = new Worker(fileURLToPath(import.meta.url), { workerData: { sab } });
    const next = () =>
      new Promise((resolveMsg, reject) => {
        worker.once("message", resolveMsg);
        worker.once("error", reject);
      });
    try {
      assert.equal((await next()).kind, "ready");
      worker.postMessage("go");
      // The worker is blocked inside the statement: only the flag reaches it.
      await new Promise((r) => setTimeout(r, 300));
      Atomics.store(flag, 0, 1);
      assert.equal((await next()).kind, "second-ready");
      worker.postMessage("go");
      await new Promise((r) => setTimeout(r, 300));
      Atomics.store(flag, 0, 1);
      const done = await next();
      assert.equal(done.kind, "done");

      assert.match(done.cancelled.out.error, /cancelled/);
      assert.ok(done.cancelled.ms < 20000, "the statement ended promptly");
      assert.equal(done.after.out.rows[0].c, 300, "the data survived");
      assert.match(done.withTimeout.out.error, /cancelled/);
      assert.doesNotMatch(done.withTimeout.out.error, /timed out/);
      assert.match(done.afterReset.out.error, /cancelled/, "the signal survives reset");
    } finally {
      await worker.terminate();
    }
  });
}
