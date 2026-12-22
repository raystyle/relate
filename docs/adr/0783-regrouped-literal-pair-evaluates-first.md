---
type: adr
area: cypher
claim: e346ff85a359e258cfd2b2a38944b1b7c8da1e7e
date: 2026-12-04
deciders: Relate maintainers
name: 0783-regrouped-literal-pair-evaluates-first
status: accepted
tags:
  - conformance
  - dialect
  - semantics
title: A regrouped product evaluates its literal pair before the other operand
REFERENCES:
  - "[[adr/0779-number-literal-chain-regroup]]"
  - "[[adr/0782-rewritten-product-refolds-negated-constants]]"
---

# ADR-0783: A regrouped product evaluates its literal pair before the other operand

## Context

[ADR-0779](./0779-number-literal-chain-regroup.md) lowers a product with
number literals in the reference engine's regrouped form, `x * (a * b)`.
Of the two residuals it recorded, the first (the second fold pass) is
modeled by [ADR-0782](./0782-rewritten-product-refolds-negated-constants.md);
the second was left unmodeled: the reference leaves an overflowing
integer literal pair unfolded, which changes its evaluation order, so
when the other operand and the pair both fail the two engines may report
different failures.

Probed on the reference engine (Cypher 25), with a dynamically typed
non-numeric operand `s` (an `UNWIND` over a mixed list), a regrouped
chain reports the pair's overflow and a chain without an overflowing
pair reports the operand's type error:

| Expression | Reference |
| --- | --- |
| `s * 9223372036854775807 * 2` | integer overflow (the pair) |
| `2 * 9223372036854775807 * s` | integer overflow (the pair) |
| `(1 / z) * 9223372036854775807 * 2`, `z = 0` | integer overflow (the pair) |
| `s * 2 * 3` | type error (the operand) |
| `(1 / z) * (9223372036854775807 * 2)`, `z = 0` | division by zero (written order) |

The regrouped product therefore runs the literal pair first; an
explicitly parenthesized `x * (pair)` is not regrouped and keeps its
written order.

## Decision

1. **A regrouped product's literal pair is its left operand.** Where
   ADR-0779's rules produce a product whose constant is itself a literal
   product, lowering emits `(a * b) * x` — on the first pass and on the
   re-fold ([ADR-0782](./0782-rewritten-product-refolds-negated-constants.md)),
   which re-applies the same step. Multiplication of the values
   involved (integer, float, duration) is commutative, so no answer
   changes — only which failure is reported when both operands fail.
2. **Nothing else moves.** A single literal operand (`x * 2`), a
   product that was not regrouped, and an explicit `x * (a * b)` keep
   their lowered order; the rewrite stays structural and folds nothing.
3. **The NaN duration rejection carries the reference's text.** A
   duration lane that scales to NaN (a zero component times an infinite
   factor, as in `duration('PT0S') * 1.0E308 * 10`) is rejected with
   `Invalid value for duration, will cause overflow. Value was NaN`, in
   the same error class as before. A non-finite factor is no longer
   rejected ahead of the lane scaling, so an infinite non-zero month lane
   reports the ordinary out-of-range error.

## Consequences

- When a non-numeric operand and an overflowing literal pair both fail,
  Relate reports the pair, as the reference does for a dynamically typed
  operand. For a statically typed one (`WITH 'a' AS s`) the reference
  rejects the type at plan time, which Relate does not check, so it now
  reports the overflow where it reported the type error.
- ADR-0779's second residual is closed; the first is ADR-0782's.

## Later references

- [ADR-0788](./0788-duration-scaling-divides-lanes-and-arithmetic-typed-everywhere.md)
  types arithmetic operands at compile time wherever written, so the
  statically typed operand of the first consequence is the reference's
  type mismatch again; it also names a non-zero month lane's infinite
  overflow with the reference's multiply sentence instead of the
  ordinary out-of-range error.
