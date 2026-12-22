// Exporting a handle's store as `.rl` bundle bytes (ADR-0935), the reverse
// of openBundle: this file creates the Note-USES-Decision graph, exports it,
// writes graph.rl, reads that file back through the product CLI
// (`relate query -d graph.rl --read-only`) and through openBundle, covers a
// schema-bearing graph and the ADR's open-transaction cut, and pins that the
// read-only view and a reset handle export their own stores. Needs the built
// bundle:
// node --test surfaces/relate-wasm/tests/export-bundle.test.mjs
// (env RELATE_WASM_PKG overrides the bundle directory; RELATE_BIN names the
// relate binary the CLI leg reads the written file back with).
//
// The cloneBundle-into-OPFS leg is not run here: this lane is Node, which
// has neither a dedicated-worker sync access handle nor
// navigator.storage.getDirectory — js/opfs.js:11-49 requires both and throws
// "OPFS needs a dedicated worker" / "OPFS is not available in this browser" —
// so `RelateDb.cloneBundle(bytes, "opfs://name")` cannot run in this lane.
// That leg lives in the browser smoke step of the same wasm-full job
// (`wasm-pack test --headless --firefox surfaces/relate-wasm`,
// .github/workflows/background-cadences.yml), in
// surfaces/relate-wasm/tests/smoke.rs's
// an_exported_opfs_bundle_clones_into_opfs_with_the_same_rows: a dedicated
// worker exports an OPFS store's bytes, clones them into a second OPFS
// name, and reads the same rows from the source and the clone.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const repo = resolve(dirname(fileURLToPath(import.meta.url)), "../../..");
const pkg = resolve(process.env.RELATE_WASM_PKG ?? join(repo, "surfaces/relate-wasm/pkg"));
const wasm = await import(pathToFileURL(join(pkg, "relate.js")).href);
wasm.initSync({ module: readFileSync(join(pkg, "relate_bg.wasm")) });
// The bundle's own envelope decoder (64-bit integers stay exact), not a bare JSON.parse.
const { parseEnvelope } = await import(pathToFileURL(join(pkg, "envelope.js")).href);
// The bundle's trap classifier: a refusal must not be mistaken for a trap.
const { isWasmTrap } = await import(pathToFileURL(join(pkg, "trap.js")).href);

const newDb = () => new wasm.RelateDb();
const run = (db, q) => parseEnvelope(db.execute(q));

/// The product binary the written graph.rl is read back with: the
/// workspace's one binary-path knob RELATE_BIN, else the release build,
/// else the debug build (the order `scripts/check-doc-examples.sh` and
/// `testing/relate-test-support` use).
function relateCli() {
  const candidates = [
    process.env.RELATE_BIN,
    join(repo, "target/release/relate"),
    join(repo, "target/debug/relate"),
  ].filter(Boolean);
  for (const candidate of candidates) {
    try {
      execFileSync(candidate, ["--version"], { stdio: "ignore" });
      return candidate;
    } catch {
      // Not this one; try the next candidate.
    }
  }
  throw new Error(
    "no relate binary found: set RELATE_BIN, or build target/release/relate, " +
      "to read the exported graph.rl back through the product CLI",
  );
}

const GRAPH = "MATCH (n:Note)-[:USES]->(d:Decision) RETURN n.name AS name ORDER BY name";

test("an exported graph is a .rl bundle the CLI and openBundle both read", () => {
  const db = newDb();
  assert.equal(
    run(db, "CREATE (:Note {name: 'retry'})-[:USES]->(:Decision {name: 'retry'}), " +
      "(:Note {name: 'outbox'})-[:USES]->(:Decision {name: 'outbox'})").error,
    null,
  );
  const before = run(db, GRAPH).rows;
  assert.deepEqual(before, [{ name: "outbox" }, { name: "retry" }]);

  const bytes = db.exportBundle();
  assert.ok(bytes instanceof Uint8Array, "exportBundle returns a Uint8Array");
  assert.equal(Buffer.from(bytes.slice(0, 8)).toString("latin1"), "MDBCLB01");

  // The written file is a real .rl container: the product CLI opens it
  // read-only and serves the same graph.
  const dir = mkdtempSync(join(tmpdir(), "relate-wasm-export-"));
  try {
    const file = join(dir, "graph.rl");
    writeFileSync(file, bytes);
    const out = execFileSync(
      relateCli(),
      ["query", "-d", file, "--read-only", "MATCH (n:Note) RETURN n.name AS name ORDER BY name"],
      { encoding: "utf8" },
    );
    assert.match(out, /retry/, out);
    assert.match(out, /outbox/, out);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }

  // The exporting build's own openBundle decodes what it exported.
  const view = wasm.RelateDb.openBundle(bytes);
  assert.deepEqual(run(view, GRAPH).rows, before);
});

test("a schema-bearing graph keeps its constraint and index after openBundle", () => {
  const db = newDb();
  assert.equal(
    run(db, "CREATE CONSTRAINT note_name FOR (n:Note) REQUIRE n.name IS UNIQUE").error,
    null,
  );
  assert.equal(run(db, "CREATE INDEX decision_id FOR (d:Decision) ON (d.id)").error, null);
  assert.equal(run(db, "CREATE (:Note {name: 'retry'})").error, null);

  const view = wasm.RelateDb.openBundle(db.exportBundle());
  const constraints = run(view, "SHOW CONSTRAINTS YIELD name RETURN name").rows.map((r) => r.name);
  assert.ok(constraints.includes("note_name"), `constraints: ${JSON.stringify(constraints)}`);
  const indexes = run(view, "SHOW INDEXES YIELD name RETURN name").rows.map((r) => r.name);
  assert.ok(indexes.includes("note_name"), `the constraint's index: ${JSON.stringify(indexes)}`);
  assert.ok(indexes.includes("decision_id"), `the range index: ${JSON.stringify(indexes)}`);
});

test("an open transaction is excluded from the export and does not refuse", () => {
  const db = newDb();
  assert.equal(run(db, "CREATE (:Committed)").error, null);
  db.begin();
  assert.equal(run(db, "CREATE (:Pending)").error, null);
  const bytes = db.exportBundle();
  db.rollback();

  const view = wasm.RelateDb.openBundle(bytes);
  assert.deepEqual(run(view, "MATCH (n:Committed) RETURN count(n) AS c").rows, [{ c: 1 }]);
  assert.deepEqual(run(view, "MATCH (n:Pending) RETURN count(n) AS c").rows, [{ c: 0 }]);
});

test("export reads and never writes: the read-only view exports too", () => {
  const source = newDb();
  assert.equal(run(source, "CREATE (:Note {name: 'retry'})").error, null);
  const view = wasm.RelateDb.openBundle(source.exportBundle());
  const again = wasm.RelateDb.openBundle(view.exportBundle());
  assert.deepEqual(run(again, "MATCH (n:Note) RETURN n.name AS name").rows, [{ name: "retry" }]);
});

test("a freed handle refuses the export instead of trapping the module", () => {
  const db = newDb();
  assert.equal(run(db, "CREATE (:Note {name: 'retry'})").error, null);
  db.free();
  let thrown = null;
  try {
    db.exportBundle();
  } catch (err) {
    thrown = err;
  }
  assert.ok(thrown instanceof Error, "a freed handle refuses with a thrown Error");
  assert.equal(isWasmTrap(thrown), false, "the refusal is not a wasm trap");
  // The instance survives the refusal: the next handle works normally.
  assert.deepEqual(run(newDb(), "RETURN 1 AS n").rows, [{ n: 1 }]);
});

test("a reset handle exports its fresh store, not the rows it replaced", () => {
  const db = newDb();
  assert.equal(run(db, "CREATE (:Gone)").error, null);
  db.reset();
  const view = wasm.RelateDb.openBundle(db.exportBundle());
  assert.deepEqual(run(view, "MATCH (n:Gone) RETURN count(n) AS c").rows, [{ c: 0 }]);
});
