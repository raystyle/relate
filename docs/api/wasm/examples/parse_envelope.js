// Reading a 64-bit INTEGER out of an envelope exactly: JSON.parse rounds
// anything past 2^53 - 1, parseEnvelope returns it as a BigInt (and keeps
// small integers and floats as numbers). Assumes relate.js, relate_bg.wasm
// and envelope.js are next to this file (see docs/api/wasm/spec.md).
import init, { RelateDb } from "./relate.js";
import { parseEnvelope } from "./envelope.js";

await init();

const db = new RelateDb();
const text = db.execute(
  "RETURN 9007199254740993 AS big, 7 AS small, 1.5 AS f, -9223372036854775808 AS min, 'x 12345678901234567890' AS s",
  null,
);

// JSON.parse rounds to the nearest double: 2^53 + 1 becomes 2^53.
const lossy = JSON.parse(text).rows[0].big;
if (lossy !== 9007199254740992) {
  throw new Error("JSON.parse is expected to round to 2^53: " + lossy);
}

const row = parseEnvelope(text).rows[0];
for (const [key, want] of [
  ["big", 9007199254740993n],
  ["small", 7],
  ["f", 1.5],
  ["min", -9223372036854775808n],
  ["s", "x 12345678901234567890"],
]) {
  if (!Object.is(row[key], want)) throw new Error(`${key}: ${String(row[key])}`);
}
