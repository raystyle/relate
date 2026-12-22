---
type: adr
area: infra
claim: c7f58ab9dd8dbeb5e169bcd17aab6500cdb2348f
date: 2026-12-21
deciders: the maintainers
name: 0990-wasm-budget-weights-per-construct
status: accepted
tags:
  - wasm
  - parser
  - stack
title: The wasm host-stack budget is calibrated per construct, with a 40 KB margin, from the parser's recursion inventory
REFERENCES:
  - "[[adr/0982-wasm-host-stack-budget]]"
---

# ADR-0990: The wasm host-stack budget is calibrated per construct, with a 40 KB margin, from the parser's recursion inventory

## Context

ADR-0982 bounded wasm nesting by a joint budget of 960 half-kilobyte units
(the 480 KB calibration stack), with one weight of 4 per expression level
and 11 per body level, measured on hand-picked constructs. Measured on the
shipped artifact (`scripts/build-wasm.sh --mode release`, with wasm-opt)
under `--stack-size=480`, that weighting overflowed the host call stack on
function-call arguments from 233 levels (accepted up to 236), on `IN`
right operands from 215 and on pattern comprehensions from about 150, and
the call and `WHEN` bodies sat within 5% of their overflow depth at 440 KB.
The set of probed constructs had been chosen by hand, so paths whose frames
are dearer than a parenthesis were missed. A first measurement on an
unoptimized bundle had also been taken, whose frames are larger than the
shipped artifact's.

## Decision

1. **The probe set is the parser's recursion inventory, not a hand list.**
   `relate/relate-parser/tests/recursion-inventory.tsv` lists every
   construct that nests inside itself as a statement template, and maps
   every parser function that re-enters expression, pattern, label, type or
   clause parsing to its construct or to a stated exemption. A native test
   fails when a recursive function has no row, proves each template parses,
   and pins each construct's cap with its N and N+1. The wasm test
   (`host-stack.test.mjs`) runs every construct at its cap and at 499.
2. **Clean at 440 KB, not only at 480 KB.** Every construct, nested to the
   deepest level the budget accepts, runs without overflow on a 440 KB host
   stack (the 480 KB calibration stack less a 40 KB margin); the test runs
   the artifact at that size. Measured on the shipped bundle, the weakest
   construct overflows at about 390 KB.
3. **Weights.** An expression level weighs 5 (was 4), a body level 13 (was
   11); the right operand of `IN` and of the string predicates adds 1, and
   a pattern comprehension adds 3. The budget stays 960. Pure nests are then
   accepted to about 188 expression levels, 157 `IN` or string-predicate
   operands, 117 pattern comprehensions, 72 body levels (`CALL`, `WHEN`,
   `FOREACH`, braced query, `DEFINE PROCEDURE`) and 52 `EXISTS`, `COUNT` or
   `COLLECT` levels; the per-construct figures are in the wasm spec and
   pinned by the native test.
4. **Measurement reference.** Caps are measured on the wasm-opt artifact; a
   bundle built without wasm-opt is not a supported artifact and has larger
   frames.

## Consequences

- Wasm caps fall again below the ADR-0982 interim figures (236 to 188
  expression levels, 85/86 to 72 body levels, 63 to 52 subquery levels):
  a breaking change to a public limit, called out in the pull request for
  the maintainers' explicit approval; native stays at 500 and restoring 500 on wasm remains the
  long-term direction (ADR-0982 decision 6).
- A new recursive parser function fails the native coverage test until it
  is classified, so a path cannot enter the grammar unprobed.
