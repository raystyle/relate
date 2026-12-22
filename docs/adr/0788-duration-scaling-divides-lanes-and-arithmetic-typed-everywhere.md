---
type: adr
area: cypher
claim: 8813f396366e63ce212eeac3aa3a4eaced98907b
date: 2026-12-05
deciders: Relate maintainers
name: 0788-duration-scaling-divides-lanes-and-arithmetic-typed-everywhere
status: accepted
tags:
  - conformance
  - dialect
  - semantics
title: Duration scaling divides each lane and names its overflow; arithmetic operands are typed wherever written
REFERENCES:
  - "[[adr/0566-compile-time-static-rejections-are-syntax-errors]]"
  - "[[adr/0715-builtin-list-result-in-boolean-position-is-an-error]]"
  - "[[adr/0779-number-literal-chain-regroup]]"
  - "[[adr/0783-regrouped-literal-pair-evaluates-first]]"
---

# ADR-0788: Duration scaling divides each lane and names its overflow; arithmetic operands are typed wherever written

## Context

[ADR-0783](./0783-regrouped-literal-pair-evaluates-first.md) left three
gaps against the reference engine (probed live, Neo4j 2026.10.1):

| Expression | Reference | Relate before |
| --- | --- | --- |
| `duration('P1M') * (1.0 / 0.0)` | `Can not multiply duration P1M with Double(Infinity) without causing overflow.` | `temporal value out of range` |
| `duration('P1M') / 0.0` | `Can not divide duration P1M with Double(0.000000e+00) without causing overflow.` | division by zero |
| `duration('P1D') / 0.0` | `PT0S` (a NaN lane, accepted by this release) | division by zero |
| `duration('PT0.000000049S') / 49` | `PT0.000000001S` | `PT0S` |
| `WITH 'a' AS s RETURN s * 9223372036854775807 * 2` | compile-time `Type mismatch: expected Float, Integer or Duration but was String` | integer overflow |

The reference's `div` divides each stored component by the divisor —
Relate multiplied by the reciprocal, which truncates differently
(`49 * (1 / 49)` is below one) — and only an integer zero divisor is a
division by zero. A component whose scaled whole part leaves the `long`
range is wrapped in one sentence naming the operation, the duration and
the factor as its value class renders it (`Long(n)`, or `Double(…)` over
Java's `%e`). And the reference types arithmetic operands during
semantic analysis wherever the operator is written — a projection, a
`SET` value, a `CASE` branch, a comprehension, any row count — where
Relate checked them only in a boolean position
([ADR-0715](./0715-builtin-list-result-in-boolean-position-is-an-error.md)'s
derived-type model).

## Decision

1. **Division divides each lane.** `duration / n` divides each stored
   component as a `double` and folds the quotients through the same
   approximate cascade as `duration * n`. An integer `0` divisor stays a
   division by zero; a float zero divisor is no error of its own — each
   lane answers its IEEE quotient and the cascade judges it.
2. **A scaled lane out of range names the operation.** The error is
   `Can not multiply|divide duration <duration> with <factor> without
   causing overflow.`, the factor rendered `Long(<n>)` for an integer and
   `Double(<%e>)` for a float (`Double(1.000000e+300)`,
   `Double(Infinity)`, `Double(-0.000000e+00)`: the shortest digits
   rounded half up to six places, the exponent signed and two digits
   wide). A NaN lane keeps
   [ADR-0779](./0779-number-literal-chain-regroup.md)'s rejection text,
   so a zero lane over a float zero divisor (`duration('P1D') / 0.0`) is
   that rejection: the reference release probed here accepts the NaN
   lane and answers `PT0S`, the release ADR-0779 recorded rejects it,
   and both duration operations follow the one NaN policy.
3. **Arithmetic operands are typed at every node.** The scope-ordered
   validation pass applies the derived-type model's operand rule to
   every `-`, `*`, `/`, `%` and `^` node it visits, with the same
   sentences and the same `SyntaxError` class
   ([ADR-0566](./0566-compile-time-static-rejections-are-syntax-errors.md)).
   A decided operand no pair admits — a literal, a typed builtin result,
   or a binding the scope carries (`WITH 'a' AS s`, an `UNWIND` element,
   a pattern entity) — is rejected at compile time, ahead of any
   run-time failure such as an overflowing literal pair. `+` keeps its
   run-time answer (it also concatenates and appends); a node holding an
   aggregate or a closed preview-gated name defers, as the boolean
   policy does; an operand the model does not decide (a property, a
   parameter, a list element) stays the runtime's.

## Consequences

- `WITH 'a' AS s RETURN s * 9223372036854775807 * 2` and
  `UNWIND [] AS x WITH 'a' AS s RETURN s * 2` fail at compile time as
  the reference does; a dynamically typed operand keeps
  [ADR-0783](./0783-regrouped-literal-pair-evaluates-first.md)'s order.
- A duration quotient can change in its last nanosecond against the
  reciprocal form, toward the reference's answer.
- Residuals: the duration constructor's own overflow (`Invalid value for
  duration, will cause overflow. Value was months=…`) keeps the generic
  out-of-range text; an integer factor scales as a `double`, where the
  reference multiplies exactly; the NaN-lane text awaits re-verification
  against a release that rejects it.

## Later references

- [ADR-0790](./0790-duration-overflow-names-its-lanes-and-integer-scaling-is-exact.md)
  models the first two residuals — the duration constructor's overflow
  names its lanes, and an integer factor scales each lane exactly — and
  corrects decision 2's wording for a float factor or a divisor: the
  reference's 2026.11 release names the lane double
  (`Invalid value for duration, will cause overflow. Value was Infinity`)
  where this ADR printed the 2026.10.1 `Can not multiply|divide …
  Double(…)` sentence; the integer-factor sentence is unchanged, and
  every duration overflow reports as an `ArgumentError`.
- [ADR-0789](./0789-list-element-and-projection-aggregate-typed-operands.md)
  narrows decision 3's runtime-left shapes: a subscript over a uniformly
  typed list is a typed operand, and a projection item's aggregate no
  longer defers; a parameter and a property stay the runtime's.
