// The joint host-stack budget (ADR-0982) holds below the stack it documents:
// every construct of the parser's recursion inventory
// (relate/relate-parser/tests/recursion-inventory.tsv), nested to the deepest
// level the budget accepts, runs without overflowing the host call stack at
// 440 KB (the calibration stack, 480 KB, less a 40 KB margin), and the
// next level and the parser's deepest nest are refused by the budget, never
// a trap. A statement that overflows poisons the whole module, so each probe
// runs in its own child process under `--stack-size`; a weight that is now too
// low (a deeper compiled frame, a new wasm-opt) fails here instead of
// silently eating the headroom. The inventory itself is held complete by the
// parser's own coverage test. Needs the built bundle:
//   node --test surfaces/relate-wasm/tests/host-stack.test.mjs
// (env RELATE_WASM_PKG overrides the bundle directory; build it with
// scripts/build-wasm.sh, which runs wasm-opt: an unoptimized bundle has larger
// frames and is not the shipped artifact). The probe machinery is
// `probe-runner.mjs`, shared with the other host-stack tests.
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  CLEAN_MARGIN_KB,
  CONSTRUCTS,
  DEEPEST_NEST,
  HALF_STACK_KB,
  budgetCap,
  isAccepted,
  probe,
} from "./probe-runner.mjs";

/** The host stack the budget must be clean at: the calibration stack less the margin. */
const CLEAN_STACK_KB = HALF_STACK_KB - CLEAN_MARGIN_KB;

for (const name of Object.keys(CONSTRUCTS)) {
  test(`${name}: clean at its cap on a ${CLEAN_STACK_KB} KB host stack, refused one level past it and at the parser's deepest nest`, () => {
    const cap = budgetCap(name);
    // The engine wraps the statement (a clause or two) differently from the
    // parser test, so the measured cap may sit one off the pinned figure.
    assert.ok(Math.abs(cap - CONSTRUCTS[name].cap) <= 1, `${name}: cap ${cap}, inventory ${CONSTRUCTS[name].cap}`);
    const clean = (depth) => probe(name, [depth], { stackKb: CLEAN_STACK_KB });
    assert.ok(isAccepted(clean(cap)), `${name} at its cap ${cap}`);
    assert.equal(clean(cap + 1), "budget", `${name} at ${cap + 1}`);
    assert.equal(clean(DEEPEST_NEST), "budget", `${name} at ${DEEPEST_NEST}`);
  });
}

test("mixes of expression and body nesting at the budget edge hold, on a 440 KB host stack", () => {
  for (const [name, bodies, expressions] of [
    ["existsInParens", 30, 100],
    ["existsInParens", 40, 60],
    ["foreachInParens", 40, 100],
    ["foreachInParens", 60, 60],
    ["callInCase", 40, 100],
    ["callInCase", 60, 60],
  ]) {
    const v = probe(name, [bodies, expressions], { stackKb: CLEAN_STACK_KB });
    assert.ok(isAccepted(v) || v === "budget", `${name} ${bodies}/${expressions}: ${v}`);
  }
});
