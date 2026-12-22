const { Database } = require("@relate/relate");

const db = Database.open(":memory:");
const conn = db.connect();

// Stop an abandoned statement from the event loop while it runs on the
// async worker thread (ADR-0906). A cancel before the statement starts is
// dropped, so cancel repeatedly until the promise settles.
async function main() {
  let settled = false;
  const run = conn
    .queryAsync("UNWIND range(1, 10000000000) AS i RETURN count(i) AS c")
    .then(
      () => null,
      (e) => e
    );
  const timer = setInterval(() => {
    if (!settled) conn.cancel();
  }, 10);
  const error = await run;
  settled = true;
  clearInterval(timer);
  if (!error || !/query cancelled/.test(error.message)) {
    throw new Error("expected the cancellation error");
  }

  // The connection stays usable.
  const n = (await conn.queryAsync("RETURN 1 AS n")).single().n;
  if (n !== 1) throw new Error("unexpected");
}

module.exports = main();
