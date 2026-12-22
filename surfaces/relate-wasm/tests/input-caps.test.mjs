// The ADR-0257 nesting rows on the wasm surface, against the built bundle.
//
// On wasm there is no worker thread: the engine runs on the embedder's native
// call stack, and the nesting cap of most constructs is the joint host-stack
// budget (ADR-0982, ADR-0990), not the parser's depth 500. So a row of the
// shared table (`relate_test_support::input_caps`) is one of two kinds:
//
//  - a budget row, named by a construct of the parser's recursion inventory
//    (relate/relate-parser/tests/recursion-inventory.tsv): accepted at the
//    construct's measured cap (`budgetCap`), refused one level past it and at
//    the table's depth N, each on a fresh process and instance (an overflow
//    poisons the instance), under the node default host stack and under the
//    480 KB calibration stack. The probe machinery is the shared
//    `probe-runner.mjs`; its `budget` verdict is the budget's refusal. Which
//    cap fired (the budget or the depth 500) is untyped on the wire until the
//    budget-typing work lands, so this test does not tell them apart itself.
//  - a depth-500 row (UNION, NEXT and property chains: nearly free on the
//    stack): accepted at N and refused at N + 1 with the `syntax error: ` head.
//    They cost no measurable stack, so they run in this process, on one
//    instance.
//
// The statements of the depth-500 rows are the shared Rust table rendered at
// test time by `tests/input_cap_statements.rs` into the cargo target
// directory (run `cargo test -p relate-wasm --test input_cap_statements`
// first; env RELATE_INPUT_CAP_STATEMENTS names another path).
//
// Usage: node --test surfaces/relate-wasm/tests/input-caps.test.mjs
// (env RELATE_WASM_PKG: the bundle scripts/build-wasm.sh wrote, default surfaces/relate-wasm/pkg)
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { CONSTRUCTS, budgetCap, isAccepted, pkg, probe } from "./probe-runner.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const target = process.env.CARGO_TARGET_DIR ?? join(here, "../../../target");
const { rows } = JSON.parse(
  readFileSync(
    process.env.RELATE_INPUT_CAP_STATEMENTS ?? join(target, "relate-wasm-tests/input-cap-statements.json"),
    "utf8",
  ),
);

/** The table rows that are not at the depth 500 on wasm, by the inventory construct that bounds them. */
const BUDGET_ROWS = {
  "nesting: parenthesised expression": "paren",
  "nesting: NOT chain": "not_chain",
  "nesting: unary minus chain": "unary_minus",
  "nesting: label `!` chain": "label_not",
  "nesting: label parentheses": "label_paren",
  "nesting: subpath pattern parentheses": "subpath_paren",
  "nesting: FOREACH": "foreach_body",
  "nesting: value type (::LIST<...>)": "list_type",
  "nesting: braced single query": "braced_query",
  "nesting: WHEN body": "when_body",
  "nesting: CALL subquery": "call_subquery",
  "nesting: list literal": "list_literal",
  "nesting: map literal": "map_literal",
  "nesting: CASE": "case_searched",
  "nesting: function call": "fn_call",
  "nesting: EXISTS subquery expression": "exists_subquery",
  "nesting: COUNT subquery expression": "count_subquery",
  "nesting: COLLECT subquery expression": "collect_subquery",
  "nesting: DEFINE PROCEDURE body": "define_procedure_body",
  "nesting: COMBINE search source": "combine_source",
};
/** Inventory constructs the table has no row for, held to the same boundary. */
const EXTRA_CONSTRUCTS = ["in_list", "pattern_comprehension"];
const DEPTH_500_ROWS = ["nesting: UNION chain", "nesting: NEXT chain", "nesting: property chain"];

const wasmModule = await import(pathToFileURL(join(pkg, "relate.js")).href);
wasmModule.initSync({ module: readFileSync(join(pkg, "relate_bg.wasm")) });

/** V8's default host stack (KB), and the calibration stack the budget is checked at. */
const STACKS = [984, 480];

test("every table row is a budget row or a depth-500 row", () => {
  const names = rows.map((row) => row.cap).sort();
  assert.deepEqual(names, [...Object.keys(BUDGET_ROWS), ...DEPTH_500_ROWS].sort());
  for (const construct of [...Object.values(BUDGET_ROWS), ...EXTRA_CONSTRUCTS]) {
    assert.ok(construct in CONSTRUCTS, `${construct} is not in the recursion inventory`);
  }
});

const boundary = (construct, tableDepth) => {
  const cap = budgetCap(construct);
  assert.ok(cap > 0 && cap < tableDepth, `${construct}: budget cap ${cap} is below the table's N ${tableDepth}`);
  for (const stackKb of STACKS) {
    const at = probe(construct, [cap], { stackKb });
    assert.ok(isAccepted(at), `${construct} at its cap ${cap}, stack ${stackKb}: ${at}`);
    for (const depth of [cap + 1, tableDepth]) {
      assert.equal(probe(construct, [depth], { stackKb }), "budget", `${construct} at ${depth}, stack ${stackKb}`);
    }
  }
};

for (const row of rows) {
  const construct = BUDGET_ROWS[row.cap];
  if (construct === undefined) continue;
  test(`${row.cap}: accepted at the budget cap, refused past it and at N`, { timeout: 300_000 }, () => {
    boundary(construct, row.n);
  });
}

for (const construct of EXTRA_CONSTRUCTS) {
  test(`${construct}: accepted at the budget cap, refused past it and at the parser's deepest nest`, { timeout: 300_000 }, () => {
    boundary(construct, 500);
  });
}

test("the depth-500 rows are exact at N and refused at N + 1 with the syntax error head", () => {
  for (const row of rows.filter((r) => DEPTH_500_ROWS.includes(r.cap))) {
    const db = new wasmModule.RelateDb(false, row.preview.join(","));
    for (const setup of row.setup) assert.equal(JSON.parse(db.execute(setup, null)).error, null);
    const atN = JSON.parse(db.execute(row.atN, null));
    assert.equal(atN.error, null, `${row.cap} at N`);
    if (row.answer !== null) {
      assert.deepEqual(atN.rows.flatMap((r) => Object.values(r)), [row.answer], row.cap);
    }
    const over = JSON.parse(db.execute(row.overN, null));
    assert.ok(over.error?.startsWith("syntax error: "), `${row.cap} at N + 1: ${over.error}`);
  }
});
