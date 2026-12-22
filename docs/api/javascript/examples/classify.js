const { Database } = require("@relate/relate");

const db = Database.open(":memory:");
const conn = db.connect();

// classify (ADR-0773) plans the statement as sent — parameters bound,
// nothing executed — and answers the EXPLAIN run's result: queryType,
// plan and notifications, no rows.
for (const src of ["CREATE (n:Person)", "PROFILE CREATE (n:Person)"]) {
  const classified = conn.classify(src);
  if (classified.queryType !== "w") throw new Error("unexpected");
  if (!classified.plan) throw new Error("the plan rides the result");
}
// Nothing executed: the graph is still empty.
if (conn.query("MATCH (n:Person) RETURN count(n) AS c").single().c !== 0) {
  throw new Error("classification executed something");
}

// A syntax error throws the same text query() reports — the caller's own
// statement, no EXPLAIN prefix injected.
const errorOf = (fn) => {
  try {
    fn();
  } catch (e) {
    return e.message;
  }
  throw new Error("must throw");
};
const classified = errorOf(() => conn.classify("MATCH (n RETURN n"));
if (classified !== errorOf(() => conn.query("MATCH (n RETURN n")) || classified.includes("EXPLAIN")) {
  throw new Error("the echo must be the caller's own: " + classified);
}

// Parameters bind, so the classification's plan is exactly the run's.
const withParams = conn.classify("MATCH (n:Person {name: $name}) RETURN n", { name: "Ada" });
if (withParams.queryType !== "r") throw new Error("parameters must bind");

// The Promise-returning form answers the same classification.
conn.classifyAsync("PROFILE CREATE (n:Async)").then((result) => {
  if (result.queryType !== "w") throw new Error("unexpected");
  console.log("classify ok");
});
