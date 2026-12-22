const { Database } = require("@relate/relate");

const db = Database.open(":memory:");
const conn = db.connect();

// Run a stored user statement read-only on the connection the application
// also writes with (ADR-0887). The write is refused at admission, before
// any work, with the AccessMode code.
async function main() {
  let refusal = null;
  try {
    await conn.readOnly(() => conn.query("CREATE (:Probe {k: 1})"));
  } catch (e) {
    refusal = e;
  }
  if (!refusal || refusal.code !== "Neo.ClientError.Statement.AccessMode") {
    throw new Error("expected the AccessMode refusal");
  }

  // Reads run in the scope, and the mode is restored afterwards: the
  // connection writes again.
  const n = await conn.readOnly(() => conn.query("RETURN 1 AS n").rows[0].n);
  if (n !== 1) throw new Error("unexpected");
  conn.query("CREATE (:Probe {k: 1})");
}

module.exports = main();
