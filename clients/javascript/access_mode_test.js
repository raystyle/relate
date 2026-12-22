// Read-only scope (ADR-0887): connection.readOnly(fn) arms the engine's read
// access mode for fn and restores the previous mode. Its own suite file (the
// classify_test.js pattern), awaited by test.js.
const assert = require("assert");
const { Database } = require("./index");

const REFUSAL = "Neo.ClientError.Statement.AccessMode";

async function accessModeSuite() {
  const db = Database.open(":memory:");
  const conn = db.connect();

  // A write inside the scope is refused at admission; nothing is written.
  await assert.rejects(
    conn.readOnly(() => conn.query("CREATE (:Probe {k: 1})")),
    (e) => e.code === REFUSAL
  );
  // Reads run, and readOnly resolves with fn's result (sync or async fn).
  assert.strictEqual(await conn.readOnly(() => conn.query("RETURN 1 AS n").rows[0].n), 1);
  assert.strictEqual(
    await conn.readOnly(async () => (await conn.queryAsync("RETURN 2 AS n")).rows[0].n),
    2
  );
  // The mode is restored: the connection writes again, nothing leaked.
  conn.query("CREATE (:Probe {k: 1})");
  assert.strictEqual(conn.query("MATCH (n:Probe) RETURN count(n) AS n").rows[0].n, 1);

  // A transaction inside the scope is read-only and the mode ends with it.
  await conn.readOnly(() => {
    conn.begin();
    try {
      assert.throws(() => conn.query("CREATE (:Probe)"), (e) => e.code === REFUSAL);
    } finally {
      conn.rollback();
    }
  });

  // A nested scope restores the outer read mode, not write.
  await conn.readOnly(async () => {
    await conn.readOnly(() => conn.query("RETURN 1 AS n"));
    assert.throws(() => conn.query("CREATE (:Probe)"), (e) => e.code === REFUSAL);
  });

  // fn's failure propagates and the mode is still restored.
  await assert.rejects(
    conn.readOnly(() => {
      throw new Error("boom");
    }),
    /boom/
  );
  conn.query("CREATE (:Probe)");

  // Overlapping scopes share one arm: a scope that ends while another is
  // still running never lifts the other's refusal.
  let release;
  const gate = new Promise((resolve) => (release = resolve));
  const first = conn.readOnly(async () => {
    await gate;
    assert.throws(() => conn.query("CREATE (:Probe)"), (e) => e.code === REFUSAL);
  });
  await conn.readOnly(() => {});
  release();
  await first;
  conn.query("CREATE (:Probe)");

  // A non-function argument is a client refusal.
  await assert.rejects(conn.readOnly(null), /readOnly takes a function/);
  conn.close();

  // The documented example runs in CI with the rest of the suite.
  await require("../../docs/api/javascript/examples/read_only.js");
}

module.exports = { accessModeSuite };
