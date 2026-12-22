// One transaction per connection: concurrent work uses another connection
// on the same database. While `writer` holds an open transaction, `reader`
// reads only committed data and runs its own autocommit statements and its
// own transaction. A second `begin()` on `writer` throws, and a failed
// statement leaves `writer` refusing every statement until `rollback()`.
//
//   node docs/api/javascript/examples/two_connections.js   (with RELATE_LIB set)
const { Database } = require("@relate/relate");

const db = Database.open(":memory:");
const writer = db.connect();
const reader = db.connect();
const count = (conn) => conn.query("MATCH (p:P) RETURN count(p) AS c").single().c;

// `fn` must throw an error whose message mentions `needle`.
const refuses = (fn, needle) => {
  try {
    fn();
  } catch (e) {
    if (!e.message.includes(needle)) throw e;
    return;
  }
  throw new Error(`expected a throw mentioning: ${needle}`);
};

writer.query("CREATE (:P {n: 1})");

// The writer's transaction: its plain query() calls join it.
writer.begin();
writer.query("CREATE (:P {n: 2})");
if (count(writer) !== 2) throw new Error("the transaction reads its own write");

// One transaction slot per connection.
refuses(() => writer.begin(), "already in a transaction");

// The reader sees only committed data and works independently.
if (count(reader) !== 1) throw new Error("the reader sees committed data only");
reader.query("CREATE (:P {n: 3})"); // its own autocommit
reader.begin();
reader.query("CREATE (:P {n: 4})");
reader.commit();
writer.commit();
if (count(reader) !== 4) throw new Error("all four nodes are committed");

// A failed statement fails the transaction: the connection refuses every
// later statement, a plain one included, until rollback. Another
// connection is unaffected.
writer.begin();
refuses(() => writer.query("RETURN nosuchvar"), "nosuchvar");
refuses(() => writer.query("RETURN 1 AS one"), "transaction failed; rollback required");
if (reader.query("RETURN 1 AS one").single().one !== 1) {
  throw new Error("the reader is unaffected by the writer's failed transaction");
}
writer.rollback();
if (writer.query("RETURN 1 AS one").single().one !== 1) {
  throw new Error("the writer works again after rollback");
}
