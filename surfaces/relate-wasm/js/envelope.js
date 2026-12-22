// Shipped with the WASM bundle (scripts/build-wasm.sh copies js/ next to
// relate.js) so every host decodes the wire envelope the same way.

const MAX_SAFE = BigInt(Number.MAX_SAFE_INTEGER);
const MIN_SAFE = BigInt(Number.MIN_SAFE_INTEGER);

// A 16-digit integer can already leave the safe window (2^53 is
// 9007199254740992), so any run of 16+ digits sends the text down the exact
// path; everything else is plain JSON.parse.
const LONG_DIGITS = /\d{16}/;

// One JSON scalar token (number, true, false, null), matched in place from
// `lastIndex`.
const SCALAR = /-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|true|false|null/y;
const INTEGER = /^-?\d+$/;

/**
 * Parse a wire envelope (the text `execute` returns, or one element of
 * `executeScript`'s array) without losing 64-bit integers.
 *
 * `JSON.parse` rounds any integer beyond ±(2^53 − 1) to a double. The engine
 * encodes a Cypher INTEGER as the exact JSON integer, so this parser applies
 * the same representation policy as the JavaScript client: an integer token
 * is a `number` when it is exactly representable and a `bigint` otherwise.
 * Floats (a token with `.` or an exponent) stay `number`, however many digits
 * they carry. Every other token is decoded by `JSON.parse` itself, so the two
 * paths agree on everything but the out-of-window integers. The envelope text
 * is unchanged; the same text parsed with `JSON.parse` is the lossy view.
 *
 * @param {string} text
 * @returns {unknown} typed by envelope.d.ts
 */
export function parseEnvelope(text) {
  if (!LONG_DIGITS.test(text)) return JSON.parse(text);
  const parser = new Parser(text);
  const value = parser.value();
  parser.end();
  return value;
}

// A strict JSON reader. Strings and in-window scalars are delegated to
// JSON.parse; only the out-of-window integer decision is made here.
class Parser {
  constructor(text) {
    this.text = text;
    this.at = 0;
  }

  // Every failure names the cursor: the position of the character being
  // judged, which no `fail` site has advanced past.
  fail(what) {
    throw new SyntaxError(`invalid envelope JSON: ${what} at position ${this.at}`);
  }

  space() {
    const t = this.text;
    while (this.at < t.length && " \t\n\r".includes(t[this.at])) this.at++;
  }

  end() {
    this.space();
    if (this.at !== this.text.length) this.fail("unexpected trailing text");
  }

  value() {
    this.space();
    const c = this.text[this.at];
    if (c === "{") return this.object();
    if (c === "[") return this.array();
    if (c === '"') return this.stringToken();
    return this.scalar();
  }

  object() {
    const entries = this.members("}", () => {
      this.space();
      if (this.text[this.at] !== '"') this.fail("expected a key");
      const key = this.stringToken();
      this.space();
      if (this.text[this.at] !== ":") this.fail("expected ':'");
      this.at++;
      return [key, this.value()];
    });
    // fromEntries creates own data properties, so a "__proto__" key is data,
    // as in JSON.parse.
    return Object.fromEntries(entries);
  }

  array() {
    return this.members("]", () => this.value());
  }

  // The comma-separated items of a collection that opens at `at`, through
  // its `close` character; `item` reads one.
  members(close, item) {
    const items = [];
    this.at++;
    this.space();
    if (this.text[this.at] === close) {
      this.at++;
      return items;
    }
    for (;;) {
      items.push(item());
      this.space();
      const c = this.text[this.at];
      if (c === close) {
        this.at++;
        return items;
      }
      if (c !== ",") this.fail(`expected ',' or '${close}'`);
      this.at++;
    }
  }

  // The string starting at `at`, decoded by JSON.parse.
  stringToken() {
    const t = this.text;
    let i = this.at + 1;
    while (i < t.length && t[i] !== '"') i += t[i] === "\\" ? 2 : 1;
    if (i >= t.length) this.fail("unterminated string");
    const token = t.slice(this.at, i + 1);
    this.at = i + 1;
    return JSON.parse(token);
  }

  scalar() {
    SCALAR.lastIndex = this.at;
    const m = SCALAR.exec(this.text);
    if (!m) this.fail("unexpected token");
    this.at = SCALAR.lastIndex;
    const token = m[0];
    if (INTEGER.test(token)) {
      const exact = BigInt(token);
      if (exact < MIN_SAFE || exact > MAX_SAFE) return exact;
    }
    return JSON.parse(token);
  }
}
