// A lone surrogate in a JS string is refused at the WebAssembly boundary
// (REL8-3302): the boundary's string encoding would silently replace an
// unpaired surrogate with U+FFFD, so execute, classify and executeScript
// answer an error envelope naming the rule instead — while a surrogate
// pair (here an emoji) crosses untouched. Assumes relate.js and
// relate_bg.wasm are next to this file (as scripts/build-wasm.sh emits
// them into surfaces/relate-wasm/pkg/; see docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";

await init();
const db = new RelateDb();

// One guard for every refusal the example pins.
const refuse = (label, envelope, needle) => {
  if (typeof envelope.error !== "string" || !envelope.error.includes(needle)) {
    throw new Error(label + ": " + JSON.stringify(envelope));
  }
};

// A raw lone surrogate in the query text: an error envelope, nothing run.
refuse("expected the well-formedness refusal", JSON.parse(db.execute("RETURN '\uD800' AS s", null)), "well-formed UTF-16");

// The same refusal for a hand-built paramsJson carrying the raw code unit
// (JSON.stringify escapes lone surrogates, so only hand-built text
// carries one raw).
refuse(
  "expected the paramsJson refusal",
  JSON.parse(db.execute("RETURN $p AS p", '{"p": "a\uD800b"}')),
  "paramsJson must be well-formed UTF-16",
);

// JSON.stringify's escaped form reaches the engine's own decode refusal
// instead (the boundary rule never trips): an error envelope either way.
refuse(
  "expected the engine's decode refusal",
  JSON.parse(db.execute("RETURN $p AS p", JSON.stringify({ p: "a\uD800b" }))),
  "invalid params JSON",
);

// classify and executeScript answer the same refusal; a script answers
// one envelope and runs nothing.
refuse("expected classify's refusal", JSON.parse(db.classify("RETURN '\uD800' AS s", null)), "well-formed UTF-16");
const scripted = db.executeScript("CREATE (:A); CREATE (:B)\uD800", null);
refuse("expected executeScript's refusal", JSON.parse(scripted[0]), "script must be well-formed UTF-16");
if (scripted.length !== 1) {
  throw new Error("expected one envelope, not one per statement: " + JSON.stringify(scripted));
}

// A non-string argument is refused too — typed, never a trap (a trap
// would kill the instance for the whole page).
refuse("expected the non-string refusal", JSON.parse(db.execute(42, null)), "query must be a string");

// A surrogate pair is well-formed, so it crosses as itself.
const pair = JSON.parse(db.execute("RETURN $p AS p", JSON.stringify({ p: "😀" })));
if (pair.error !== null || pair.rows[0].p !== "😀") {
  throw new Error("a surrogate pair must cross untouched: " + JSON.stringify(pair));
}

console.log("lone surrogate ok: refused at the boundary, pairs cross untouched");
