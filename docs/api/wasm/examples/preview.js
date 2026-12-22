// The typed preview opt-in (ADR-0719): a wasm host has no process
// environment, so the page passes the opt-in at construction (and at
// RelateDb.open for an OPFS store). Assumes relate.js and relate_bg.wasm
// are next to this file (see docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();

const rows = (db) =>
  JSON.parse(
    db.execute(
      "SHOW SETTINGS YIELD name WHERE name STARTS WITH 'relate.preview.' RETURN name",
      null,
    ),
  ).rows.map((row) => row.name);

// With the opt-in: the feature resolves and SHOW SETTINGS reports it.
const opted = new RelateDb(false, "ontology");
if (JSON.stringify(rows(opted)) !== JSON.stringify(["relate.preview.ontology"])) {
  throw new Error("expected the ontology row: " + JSON.stringify(rows(opted)));
}

// Without it: no row, and the gated procedure family refuses.
const plain = new RelateDb();
if (rows(plain).length !== 0) {
  throw new Error("expected no preview rows: " + JSON.stringify(rows(plain)));
}
const refused = JSON.parse(
  plain.execute("CALL db.ontology.get() YIELD ontology RETURN ontology", null),
);
if (!JSON.stringify(refused).includes("preview feature 'ontology' is not enabled")) {
  throw new Error("expected the preview gate: " + JSON.stringify(refused));
}

// An unknown name warns via console.warn and is ignored while valid names still apply.
const warnings = [];
const origWarn = console.warn;
console.warn = (...args) => warnings.push(args.join(" "));
let mixed;
try {
  mixed = new RelateDb(false, "ontology,nope");
} finally {
  console.warn = origWarn;
}
if (JSON.stringify(rows(mixed)) !== JSON.stringify(["relate.preview.ontology"])) {
  throw new Error("expected valid ontology row alongside unknown name: " + JSON.stringify(rows(mixed)));
}
if (!warnings.some((w) => w.includes("unknown preview feature 'nope'"))) {
  throw new Error("expected an unknown-name warning, got: " + JSON.stringify(warnings));
}
