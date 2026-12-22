// A long CALL … IN TRANSACTIONS loop with a per-node EXISTS commits every
// round on the WASM engine (ADR-0845): each batch is its own nested-
// evaluation budget window, so the single-threaded engine no longer spends
// one statement-wide allowance across rounds. 600 rounds x 2000 nodes is
// 1.2M passes, past the 1M statement budget (ADR-0670). Needs the built
// bundle: node --test surfaces/relate-wasm/tests/batch-budget.test.mjs
// (env RELATE_WASM_PKG overrides the bundle directory).
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const repo = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
const pkg = resolve(process.env.RELATE_WASM_PKG ?? join(repo, "surfaces/relate-wasm/pkg"));

test("600 one-row batches over 2000 nodes all commit", { timeout: 180_000 }, async () => {
  const wasm = await import(pathToFileURL(join(pkg, "relate.js")).href);
  wasm.initSync({ module: readFileSync(join(pkg, "relate_bg.wasm")) });
  const db = new wasm.RelateDb();
  const run = (q) => JSON.parse(db.execute(q));

  assert.equal(run("UNWIND range(1, 2000) AS i CREATE (:N {i: i})").error, null);
  const out = run(
    "UNWIND range(1, 600) AS i CALL (i) { MATCH (n:N) " +
      "WHERE NOT EXISTS {(n)-[r WHERE type(r) IN ['A','B']]->(:N)} RETURN count(*) AS c } " +
      "IN TRANSACTIONS OF 1 ROW ON ERROR BREAK REPORT STATUS AS s " +
      "RETURN count(*) AS rows, sum(CASE WHEN s.committed THEN 1 ELSE 0 END) AS committed",
  );
  assert.equal(out.error, null);
  assert.deepEqual(out.rows, [{ rows: 600, committed: 600 }]);
});
