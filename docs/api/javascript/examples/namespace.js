const { Database } = require("@relate/relate");

const db = Database.open(":memory:");

// Omitting the argument connects to the default "neo4j" namespace.
const conn = db.connect();
conn.query("CREATE (n:Person {name: 'Ada'})");

// Connect straight into another fixed namespace; names match
// case-insensitively. system runs the administration set (SHOW
// DATABASES), and the result reports the namespace it ran in.
const system = db.connect("SYSTEM");
if (system.query("SHOW DATABASES").namespace !== "system") {
  throw new Error("unexpected");
}

// Switch an open connection's namespace between transactions.
system.setNamespace("neo4j");
const result = system.query("MATCH (n:Person) RETURN n.name AS name");
if (result.rows[0].name !== "Ada") {
  throw new Error("unexpected");
}

// Unknown names and in-transaction switches throw.
try {
  db.connect("nope");
  throw new Error("expected unknown-namespace error");
} catch (e) {
  if (!e.message.endsWith("Graph not found: nope")) throw e;
}
conn.begin();
try {
  conn.setNamespace("system");
  throw new Error("expected in-transaction error");
} catch (e) {
  if (!e.message.endsWith("Cannot change the namespace while a transaction is open.")) throw e;
}
conn.rollback();
