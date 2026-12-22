// Export a store as .rl bundle bytes (ADR-0935), the reverse of
// openBundle: the bytes a page can hand to the host as a file, and the
// same bytes reopen the graph. Assumes relate.js and relate_bg.wasm are
// next to this file (see docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();
const db = new RelateDb();

// Every query result in this example goes through one policy: an envelope
// carrying an `error` has no `rows`, so it is thrown, never read.
function run(db, query) {
  const envelope = JSON.parse(db.execute(query, null));
  if (envelope.error !== null) {
    throw new Error(`"${query}" failed: ` + envelope.error);
  }
  return envelope;
}

run(db, "CREATE (:Note {name: 'retry'})");

// The commit was never checkpointed (an in-memory store has no
// checkpoint), and the image still carries it: the cut dumps the live
// graph, so nothing committed is dropped.
const bytes = db.exportBundle();
if (!(bytes instanceof Uint8Array)) {
  throw new Error("exportBundle returns a Uint8Array, got: " + bytes);
}
// A .rl single-file container starts with its magic.
const magic = String.fromCharCode(...bytes.slice(0, 8));
if (magic !== "MDBCLB01") {
  throw new Error("expected a .rl container, got magic: " + magic);
}

// The exported bytes reopen: the image keeps this handle's codec (JSON,
// wasm32's default), which the exporting build's own openBundle decodes.
const reopened = RelateDb.openBundle(bytes);
const found = run(reopened, "MATCH (n:Note) RETURN n.name AS name");
if (found.rows.length !== 1 || found.rows[0].name !== "retry") {
  throw new Error("the export did not reopen: " + JSON.stringify(found));
}

// An open explicit transaction is excluded from the image and does not
// refuse: its writes stay staged, so the export is the last committed
// state.
db.begin();
run(db, "CREATE (:Staged)");
const committed = RelateDb.openBundle(db.exportBundle());
db.rollback();
const staged = run(committed, "MATCH (n:Staged) RETURN count(n) AS c");
if (staged.rows[0].c !== 0) {
  throw new Error("the open transaction leaked into the export: " + JSON.stringify(staged));
}
