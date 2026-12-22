// The probe runner shared by the wasm host-stack tests (ADR-0982): one nested
// statement per child process, because a statement that overflows the host
// call stack poisons the whole module. The child entry is this same file
// (`node [--stack-size=KB] probe-runner.mjs child NAME ARG...`); the parent
// side is `probe`. Needs the built bundle (env RELATE_WASM_PKG overrides the
// bundle directory).
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = fileURLToPath(import.meta.url);
const repo = resolve(dirname(here), "../../..");
/** The parser's recursion inventory (one row per nesting construct). */
const INVENTORY_PATH = join(repo, "relate/relate-parser/tests/recursion-inventory.tsv");

const INVENTORY_ROWS = readFileSync(INVENTORY_PATH, "utf8").split("\n");

/** name -> {pre, open, core, close, post, cap} for every inventory construct. */
export const CONSTRUCTS = Object.fromEntries(
  INVENTORY_ROWS.filter((line) => line.startsWith("construct\t")).map((line) => {
    const [, name, pre, open, core, close, post, cap] = line.split("\t");
    return [name, { pre, open, core, close, post, cap: Number(cap) }];
  }),
);

/** The parser's nesting depth cap (the inventory's `limit` row, checked against the parser). */
export const MAX_NESTING_DEPTH = (() => {
  const row = INVENTORY_ROWS.find((line) => line.startsWith("limit\tmax_nesting_depth\t"));
  const value = Number(row?.split("\t")[2]);
  if (!Number.isInteger(value)) throw new Error(`${INVENTORY_PATH}: no numeric limit row`);
  return value;
})();

/** The deepest nest the parser's own cap accepts: the probe depth that must be refused by the budget. */
export const DEEPEST_NEST = MAX_NESTING_DEPTH - 1;

const nest = ({ pre, open, core, close, post }) => (n) =>
  `${pre}${r(open, n)}${core}${r(close, n)}${post}`;

export const pkg = resolve(process.env.RELATE_WASM_PKG ?? join(repo, "surfaces/relate-wasm/pkg"));

const r = (s, n) => s.repeat(n);

/** Half of V8's default ~984 KB stack: the budget's calibration stack. */
export const HALF_STACK_KB = 480;

/** The margin the shipped bundle is proven clean under: the stack the host-stack test runs at is `HALF_STACK_KB - CLEAN_MARGIN_KB`. */
export const CLEAN_MARGIN_KB = 40;

/**
 * name -> statement builder over the nest depths (a, b): every inventory
 * construct (one depth) and the mixes of two construct kinds (two depths).
 */
export const NESTS = {
  ...Object.fromEntries(Object.entries(CONSTRUCTS).map(([name, c]) => [name, nest(c)])),
  existsInParens: (n, m) =>
    `RETURN ${r("EXISTS { RETURN ", n)}${r("(", m)}1${r(")", m)}${r(" }", n)}`,
  foreachInParens: (n, m) =>
    `${r("FOREACH (x IN [1] | ", n)}CREATE (:A {p: ${r("(", m)}1${r(")", m)}})${r(")", n)}`,
  callInCase: (n, m) =>
    `${r("CALL { ", n)}RETURN ${r("CASE WHEN true THEN ", m)}1${r(" END", m)} AS x${r(" }", n)} RETURN x`,
};

/**
 * Run `NESTS[name](...args)` in a fresh child under `--stack-size=stackKb` and
 * return its verdict: `ran` (no error), `parsed` (the statement parsed and
 * then failed a semantic or type check), `budget` (the host-stack budget's own
 * refusal), `error: <text>` (any other error: an invalid template, the native
 * depth cap, a storage error) or `THROW <text>` (the call threw: a trap or a
 * host overflow).
 */
export function probe(name, args = [], { stackKb = HALF_STACK_KB } = {}) {
  return spawnSync(
    process.execPath,
    [`--stack-size=${stackKb}`, here, "child", name, ...args.map(String)],
    { encoding: "utf8", env: { ...process.env, RELATE_WASM_PKG: pkg } },
  ).stdout.trim();
}

/** A verdict that means the statement parsed under the budget. */
export const isAccepted = (v) => v === "ran" || v === "parsed";

/** The verdict of one statement's error text (see [`probe`]). */
function verdict(error) {
  if (error === "") return "ran";
  if (error.includes("host stack budget")) return "budget";
  // An error after parsing finished (a type or semantic error of a template
  // that is valid syntax) still proves the nest parsed; every other text
  // (a parse error, the native depth cap, a storage or memory-limit error) is
  // reported as itself and fails the test that expected a clean parse.
  return /^(syntax error: (?!parse error)|type error: |IndexDoesNotExist)/.test(error)
    ? "parsed"
    : `error: ${error}`;
}

/**
 * The deepest `n` the host-stack budget accepts for `NESTS[name](n)`, by
 * bisection inside one child on the default host stack (the budget decides
 * before any deep recursion, so no stack knob is needed).
 */
export function budgetCap(name) {
  const out = spawnSync(process.execPath, [here, "cap", name], {
    encoding: "utf8",
    env: { ...process.env, RELATE_WASM_PKG: pkg },
  }).stdout.trim();
  return Number(out);
}

if (process.argv[1] === here && process.argv[2] === "cap") {
  const wasm = await import(pathToFileURL(join(pkg, "relate.js")).href);
  wasm.initSync({ module: readFileSync(join(pkg, "relate_bg.wasm")) });
  const db = new wasm.RelateDb(false, "hybrid-search,local-callables");
  const accepted = (n) => isAccepted(verdict(JSON.parse(db.execute(NESTS[process.argv[3]](n))).error ?? ""));
  let [lo, hi] = [1, DEEPEST_NEST];
  if (accepted(hi)) console.log(hi);
  else {
    while (hi - lo > 1) {
      const mid = (lo + hi) >> 1;
      if (accepted(mid)) lo = mid;
      else hi = mid;
    }
    console.log(lo);
  }
}

if (process.argv[1] === here && process.argv[2] === "child") {
  const [, , , name, ...args] = process.argv;
  const wasm = await import(pathToFileURL(join(pkg, "relate.js")).href);
  wasm.initSync({ module: readFileSync(join(pkg, "relate_bg.wasm")) });
  try {
    const db = new wasm.RelateDb(false, "hybrid-search,local-callables");
    const envelope = JSON.parse(db.execute(NESTS[name](...args.map(Number))));
    console.log(verdict(envelope.error ?? ""));
  } catch (e) {
    console.log(`THROW ${String(e).slice(0, 80)}`);
  }
}
