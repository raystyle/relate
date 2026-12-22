// Pure-JS pins for js/envelope.js (no bundle needed): node --test surfaces/relate-wasm/tests/envelope.test.mjs
import assert from "node:assert/strict";
import { test } from "node:test";
import { parseEnvelope } from "../js/envelope.js";

test("integers past 2^53 are exact BigInts, the rest stay numbers", () => {
  const v = parseEnvelope('{"a":9007199254740993,"b":9007199254740991,"c":-9007199254740992,"d":7,"e":-9223372036854775808,"f":9223372036854775807}');
  assert.deepEqual(v, { a: 9007199254740993n, b: 9007199254740991, c: -9007199254740992n, d: 7, e: -9223372036854775808n, f: 9223372036854775807n });
});

test("floats keep number, however many digits", () => {
  const v = parseEnvelope('[1.5,12345678901234567890.0,1e30,0.12345678901234567,12345678901234567]');
  assert.deepEqual(v, [1.5, 12345678901234567890, 1e30, 0.12345678901234567, 12345678901234567n]);
});

test("digits inside strings and keys are untouched; escapes decode", () => {
  const v = parseEnvelope('{"12345678901234567890":"x 12345678901234567890 \\" \\u00e9","n":null,"t":true,"l":[[],{}]}');
  assert.deepEqual(v, { "12345678901234567890": 'x 12345678901234567890 " é', n: null, t: true, l: [[], {}] });
});

test("texts without a long digit run are plain JSON.parse", () => {
  const text = '{"rows":[{"a":1}],"error":null}';
  assert.deepEqual(parseEnvelope(text), JSON.parse(text));
});

test("agrees with JSON.parse on every value that is not a big integer", () => {
  const doc = '{"columns":["a"],"rows":[{"a":[1,2.5,"s",{"k":null}]}],"x":"9999999999999999999 text","stats":{"n":0}}';
  assert.deepEqual(parseEnvelope(doc), JSON.parse(doc));
});

test("malformed text throws SyntaxError", () => {
  for (const bad of ['{"a":12345678901234567890', '{"a":12345678901234567890,}', '[12345678901234567890] x', '{"a" 12345678901234567890}']) {
    assert.throws(() => parseEnvelope(bad), SyntaxError, bad);
  }
});

test("-0 and in-window integers decode as JSON.parse does, on the exact path too", () => {
  const v = parseEnvelope("[-0,0,-7,12345678901234567890]");
  assert.ok(Object.is(v[0], -0), "-0 stays negative zero");
  assert.deepEqual(v.slice(1), [0, -7, 12345678901234567890n]);
});

test("every failure names the offending position", () => {
  assert.throws(() => parseEnvelope("[12345678901234567890 x]"), /expected ',' or '\]' at position 22/);
  assert.throws(() => parseEnvelope('{1:12345678901234567890}'), /expected a key at position 1/);
  assert.throws(() => parseEnvelope("[12345678901234567890] x"), /trailing text at position 23/);
});

test("a __proto__ key is data", () => {
  const v = parseEnvelope('{"__proto__":12345678901234567890}');
  assert.equal(Object.getPrototypeOf(v), Object.prototype);
  assert.equal(Object.getOwnPropertyDescriptor(v, "__proto__").value, 12345678901234567890n);
});
