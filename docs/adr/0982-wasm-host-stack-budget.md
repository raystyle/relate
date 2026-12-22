---
type: adr
area: wasm
claim: da528d5d6e3cb14b75432c7f8f7679f437d733a3
date: 2026-12-21
deciders: the maintainers
name: 0982-wasm-host-stack-budget
status: accepted
tags:
  - wasm
  - limits
  - stack
title: The wasm surface bounds nesting by a joint host-stack budget and latches a dead module
REFERENCES:
  - "[[adr/0257-query-input-limits]]"
  - "[[adr/0259-query-execution-stack-provisioning]]"
  - "[[adr/0815-wasm-polled-statement-deadline]]"
  - "[[adr/0975-wasm-physical-memory-backstop]]"
---

# ADR-0982: The wasm surface bounds nesting by a joint host-stack budget and latches a dead module

## Context

ADR-0257 caps nesting at 500 levels and ADR-0259 provisions a big-stack
worker so every host reaches it. The wasm surface has no worker thread:
its recursion runs on the JavaScript host's call stack (about 984 KB in
Node, similar on a Chromium main thread), which the 16 MiB wasm linear
stack does not bound. Measured on the release bundle, one fresh process
per probe:

| construct | deepest statement that runs | host stack per level |
| --- | --- | --- |
| COUNT, COLLECT subquery | 187, 189 | about 5.2 KB |
| CALL body, WHEN body | 217, 221 | about 4.5 KB |
| EXISTS subquery | 235 | about 4.2 KB |
| FOREACH | 280 | about 3.5 KB |
| parenthesis, function call, CASE, map | 499 (no headroom) | 1.6 to 1.9 KB |
| list, UNION, NEXT, property chain, labels | 500 | under 0.4 KB |

Classification (parse, lowering, planning) is 65 to 80 percent of the
per-level cost. A statement deeper than the figure for its construct
throws the host's stack-overflow error. Afterwards the module is
corrupted (as after an allocation abort, ADR-0975): the wasm shadow-stack pointer is not restored and the binding
layer's borrow flag stays set, so the same handle refuses every call and a
fresh handle can trap out of bounds. The expression constructs that
reach 500 do so with almost no headroom, and a body level beside them
overflows, so the exposure is mixed nesting, not one construct.

## Decision

1. **One joint stack budget, on wasm only.** The parser takes an optional
   `max_stack_units`. Its three nesting counters (expression, statement
   block, clause) add a weight per level instead of one: 4 for an
   expression level and 11 for a body level, in units of 0.5 KB rounded up
   from the worst measured construct. The wasm budget is 960 units, half of
   the measured host stack. That leaves about 240 expression levels, about
   87 body levels, and proportional mixes. Native and every other surface
   pass `None` and keep the 500 of ADR-0257 unchanged.
2. **The refusal is the existing typed nesting error:** the same class,
   Neo4j code and GQLSTATUS as the ADR-0257 refusal; only the text names
   the wasm budget.
3. **Weights live in one table, with the measurement that produced
   them.** The two weights, the budget, and the measured per-level cost of
   every construct they were derived from sit in one committed table; the
   parser reads the weights from it and nothing else restates them. A CI
   test re-measures every construct and a mixed statement on the shipped
   (size-optimised) bundle under half of the smallest supported host
   stack, and fails when any statement the budget admits overflows or a
   weight is now below the measured cost, so a deeper compiled frame
   cannot silently eat the headroom.
4. **The budget is sized against the smallest supported host stack, not
   Node's.** Node and a headless Chromium main thread measure the same
   (about 984 KB; FOREACH 276 against 280, EXISTS 241 against 235, COUNT
   188 against 187). Firefox and Safari main threads are measured by the
   same probe in the same CI test (headless Firefox is available there);
   Safari has no headless mode and is measured by hand on a release. Until
   a smaller stack is measured the budget is the Node figure above, and the
   first measurement below it lowers the budget, not the headroom.
5. **A dead module is one defined state, whatever killed it.** A host
   stack overflow and an allocation abort (the `unreachable` trap that
   ADR-0975's physical backstop prevents on the guarded paths but cannot
   rule out elsewhere) leave the module in the same condition: the wasm
   shadow-stack pointer is not restored and the binding layer's borrow flag
   stays set, so it cannot be repaired from inside. The shipped glue
   catches any error `isWasmTrap` classifies from an exported entry, latches
   the module dead and throws a typed `RelateWasmDeadError` carrying the
   cause (`stack-overflow` or `trap`); every later call, including
   constructing a new handle, throws it without entering wasm. Its message
   names the cause and says to reload the module. The specification states
   that the instance is unrecoverable. Errors the engine returns as JSON
   envelopes (this ADR's nesting refusal, ADR-0975's resource-limit
   refusals) are not traps and never latch.
6. **Lifting the cap is the long-term direction.** Making the dominant
   walkers (statement-body lowering and planning first, by measurement)
   iterative or heap-stacked raises the budget until wasm reaches 500; each
   conversion lands with its measured weight change.

## Consequences

- The maintainers approved lowering the documented wasm nesting cap as an
  interim measure; restoring 500 is the long-term direction (decision 6).

- A statement nested past the wasm budget is refused with a typed error
  instead of killing the module; mixed nesting is covered.
- **Public contract change, wasm only:** the documented nesting cap on
  wasm drops from 500 to the weighted budget, and `RelateWasmDeadError`
  joins the surface. The wasm specification, its limits table and the
  client reference change with the implementation.
- Browsers and an optimised bundle may use a different stack per level;
  the budget is derived on the bundle that ships, and its half-stack
  headroom absorbs the difference measured so far.

## Later references

- The shipped poisoned-module refusal is a plain `Error` carrying the
  `engine poisoned: …` message and the stable `code` `ENGINE_POISONED` (also in
  the envelope), not the typed `RelateWasmDeadError` decision (5) names. The
  decision stands: the typed error is a public type and is deferred to the
  owner's breaking-change window; the wasm spec documents the shipped form.
- The weights, the 440 KB margin and the probe inventory were revised on
  the shipped bundle: see [[adr/0990-wasm-budget-weights-per-construct]].
