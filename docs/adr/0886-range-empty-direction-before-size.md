---
type: adr
area: cypher
claim: 4d385a25ea255d93bffe204db2b981043633d238
date: 2026-12-10
deciders: the maintainers
name: 0886-range-empty-direction-before-size
status: accepted
tags:
  - conformance
  - functions
title: A range running away from its end bound is empty before any size computation
REFERENCES:
  - "[[adr/0175-list-and-string-form-conversions]]"
  - "[[adr/0569-integer-division-overflow-checked]]"
SUPERSEDES:
  - "[[adr/0175-list-and-string-form-conversions]]"
---

# 0886: A range running away from its end bound is empty before any size computation

## Context

[ADR-0175](./0175-list-and-string-form-conversions.md) decided that `range()` computes its element count first
and raises the arithmetic-overflow error when that computation leaves
64-bit integers, so `range(1, -Infinity)` — `-Infinity` saturating to the
INTEGER minimum — errored (`end - start` overflows) while a direction-empty
range with unsaturated bounds answered `[]`. The decision rested on the
reference engine's 2026.09 behavior.

The reference engine's 2026.11.0 release decides emptiness from the
bounds and the step's sign first. `range(1, -Infinity)`,
`range(1, -9223372036854775808)`, `range(-9223372036854775808, 1, -1)`,
`range(9223372036854775807, -9223372036854775808)` and
`range(-9223372036854775808, 9223372036854775807, -1)` all answer `[]`.
Only a range that can produce elements computes its size, and a size that
leaves 64-bit integers (`range(-9223372036854775808, 9223372036854775807)`,
`range(-Infinity, 5)`, `range(-9223372036854775808, 0, 9223372036854775807)`
— the subtraction itself overflows even though two elements would result)
is the overflow error, status 22003 with the arithmetic-overflow cause.

## Decision

`range()` resolves in two ordered steps:

1. If the step's direction cannot reach the end bound from the start (a
   positive step with start above end, a negative step with start below
   end), the result is the empty list, decided on the bounds alone, whatever
   their values and however they were produced (an INTEGER, or a FLOAT
   saturated to the INTEGER limits).
2. Otherwise the size is computed with checked arithmetic, and a size past
   64-bit integers is the arithmetic-overflow error the engine's integer
   overflows already use.

Everything else in ADR-0175's `range()` rules stands: the float conversion,
the zero-step rejection, and the static float-literal gate. `range(5, 1,
-Infinity)` is still `[5]` and `range(1, 3, 9223372036854775807)` is still
`[1]`. Both readers of the resolved range — the value-producing function and
`UNWIND` over it — share the one resolution.

## Alternatives considered

- **Keep ADR-0175's size-first order.** Rejected: it raises for a range whose
  answer is empty on the reference, and the error depends on how a bound
  saturated rather than on the range.
- **Compute the size in a wider integer type and only error when the result
  exceeds the INTEGER range.** Rejected: the reference errors on the
  subtraction itself (`range(-9223372036854775808, 0, 9223372036854775807)`),
  so a wider computation would answer a list where it raises.

## Consequences

- `range(1, -Infinity)` and the other saturated empty directions return `[]`
  instead of `integer out of range`; the non-empty overflow cases keep the
  error.
- ADR-0175 gains a **Later references** note for the size-computation rule.
- A non-empty range too large to build is refused by the allocation budget
  rather than by the reference's list-size limit; that difference is
  unchanged by this decision.
