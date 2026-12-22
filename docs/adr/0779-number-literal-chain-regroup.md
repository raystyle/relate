---
type: adr
area: cypher
claim: 4e9861ff16561485906ebb464dc2facbcdc86e22
date: 2026-12-04
deciders: Relate maintainers
name: 0779-number-literal-chain-regroup
status: accepted
tags:
  - conformance
  - dialect
  - semantics
title: A product of number literals regroups the reference engine's way before it evaluates
REFERENCES:
  - "[[adr/0046-cypherlite-parser-memorydb-runtime]]"
  - "[[adr/0503-template-keyed-plan-cache]]"
---

# ADR-0779: A product of number literals regroups the reference engine's way before it evaluates

## Context

Relate evaluated a chain of multiplications left to right, exactly as
written: `x * 1.0E308 * 10` multiplied `x` by `1.0E308`, then the result
by `10`. Every step was correct IEEE and checked-integer arithmetic, yet
the answers parted from the reference engine on ordinary expressions,
because the reference engine does not evaluate the chain as written. Its
planner's constant-folding pass rewrites a product before execution: it
multiplies the chain's number literals together first and the
non-literal operand by that product last. Probed live (Cypher 25, an
empty database), with the left-to-right answer beside each:

| Expression | Reference | Left to right |
| --- | --- | --- |
| `x * 1.0E308 * 10`, `x = 0.0` | `NaN` | `0.0` |
| `x * 0.2 * 0.3`, `x = 0.1` | `0.006` | `0.006000000000000001` |
| `x * 1.0E10 * 1.0E-10`, `x = 1.0E308` | `1.0E308` | `Infinity` |
| `x * 10 * 0.0`, `x = 1.0E308` | `0.0` | `NaN` |
| `x * 2 * 0`, `x = 9223372036854775807` | `0` | integer overflow |
| `x * 9223372036854775807 * 2`, `x = 0` (or `null`) | integer overflow | `0` (`null`) |
| `duration('PT0S') * 1.0E308 * 10` | rejected (`Value was NaN`) | `PT0S` |

The last row is the visible symptom: the zero duration is multiplied by
`1.0E308 * 10`, which is infinity, and zero times infinity is a NaN
duration component the reference rejects. No change inside the duration
scaling can produce that answer — the duration code receives a different
factor — so the divergence is the regrouping, and it is not specific to
durations. (The rejection is the reference's answer from its 2026.11
release, which rejects a NaN duration component; earlier releases
accepted one, so there the regrouped chain answered `PT0S` too.)

The probes fix the rule's extent:

- **Only products regroup.** `x + 0.2 + 0.3` (`0.6000000000000001`),
  `x - 1 + 1` at the integer maximum, `x / 2 / 2`, `x * 2 / 4` and
  `x * 2 - 1` all keep their written order.
- **Only number constants move.** A variable or a caller's parameter
  between the literals blocks it (`x * y * 10`, `x * 0.2 * y * 0.3`,
  `x * 10 * $p`); so do the `Infinity` and `NaN` keywords, which the
  reference does not treat as number literals.
- **A constant is a number literal or literal-only arithmetic.**
  Parentheses are transparent (`(x * 0.2) * 0.3` regroups), a leading
  literal moves right (`0.2 * x * 0.3` regroups), a literal-only sum,
  quotient, remainder or power is a constant (`x * (0.1 + 0.1) * 0.3`,
  `x * 2 ^ 2 * 0.25`), and a minus written on the number is a negative
  literal (`x * -0.2 * 0.3`). The negation of a parenthesized integer
  constant folds to a literal (`x * -(2) * 0.5` answers `-1.0E308` for
  `x = 1.0E308`); the negation of a parenthesized float does not — the
  reference rewrites it to a subtraction from zero that its pass leaves
  unfolded (`x * -(0.2) * 0.3` and `x * --0.2 * 0.3` keep their order).
- **The literal pair multiplies with the ordinary arithmetic.** A
  pair whose integer product overflows stays unfolded and fails when the
  product evaluates — whatever the other operand is, `null` included —
  and a product that never evaluates (`UNWIND [] AS x RETURN x *
  9223372036854775807 * 2`) fails nothing.

## Decision

1. **A product lowers in the regrouped form.** The front end's lowering
   of `*` applies the reference's product rules bottom-up, in its order:
   a product of two number constants is a constant; a constant left
   operand moves right; a constant right operand of a product whose own
   operand is a constant multiplies with that constant first, the
   product's other operand moving out; and the result regroups again, so
   a longer chain collapses to one constant product on the right
   (`x * a * b * c` lowers as `x * ((a * b) * c)`). A number constant is
   what the probes above found: a number literal, a negative literal, a
   unary plus over a constant, the negation of an integer constant, or
   `+ - * / % ^` over two constants.

2. **The rewrite is structural; nothing folds at lowering.** The
   regrouped constant subtree evaluates at run time to exactly the value
   the reference folds it to — the same checked integer and IEEE float
   arithmetic — and a subtree whose fold the reference declines (integer
   overflow, integer division by zero) fails the same way when it
   evaluates. Lowering reorders the tree and computes nothing, so it can
   neither fail a statement whose product never evaluates nor drift from
   the run-time arithmetic.

3. **An extracted number literal is still a literal.** The plan cache
   compiles a template from the statement's rewritten text, its literals
   replaced by typed placeholders
   ([ADR-0503](./0503-template-keyed-plan-cache.md)). Being value-free,
   the rewrite reads an integer or float placeholder as the literal it
   stands for — the placeholder kind is the normalizer's own tag table,
   read through one reader beside it — so the parameterized compile, a
   template hit with different literal values, and the uncached compile
   of the literal text all regroup alike.

4. **Everything else is unchanged.** No other operator regroups; the
   authored column name of an unaliased product is its source text, not
   the regrouped tree; the parser keeps its tree
   ([ADR-0046](./0046-cypherlite-parser-memorydb-runtime.md)) and the
   rewrite lives in lowering alone.

## Alternatives considered

- **Keep left-to-right evaluation and record the divergence.** Every
  step is defensible arithmetic, but the answers differ from the
  reference on ordinary expressions — the last-place rounding of any
  float product with two literals, overflow appearing or disappearing,
  NaN against zero — with no way for a query author to tell which
  engine is right. Rejected: the dialect follows the reference's
  answers.
- **Fold the literal pair to a value at lowering.** Faithful to the
  reference's mechanism, but a cached template's plan is reused across
  literal values, so a folded value would be wrong for every later hit;
  folding would force every literal-bearing product out of the plan
  cache. Rejected: the structural rewrite gives the same answers and
  keeps the cache.
- **Keep the literals of a product out of auto-parameter extraction.**
  A token-level guard cannot see precedence, parentheses or the
  negative-literal spelling, and would still cost a cache miss on every
  product. Rejected for the typed placeholder reading of decision 3.
- **Port the reference's whole folding pass.** The pass also rewrites a
  unary minus to a subtraction from zero (so `-z` answers `0.0` for
  `z = 0.0` where Relate answers `-0.0`) and folds literal comparisons.
  Rejected as out of scope: each is its own observable dialect change
  and gets its own decision.

## Consequences

- Products carrying number literals answer the reference's values:
  `duration('PT0S') * 1.0E308 * 10` and its `-1.0E308` twin are rejected
  as the explicitly parenthesized product already was, `x * 0.2 * 0.3`
  answers `0.006`, and an overflowing integer literal pair fails
  whatever it multiplies.
- Two residuals remain, both recorded rather than modeled:
  - The reference re-runs its folding pass over a subtree it has just
    rewritten, and on that second pass a negated parenthesized float
    has become a foldable subtraction. A product carrying one beneath a
    regrouped or commuted product therefore regroups further there
    (`x * -(0.2) * 0.3 * 2` answers `-0.012` for `x = 0.1`); Relate keeps
    the first-pass reading throughout (`-0.012000000000000002`).
  - The reference leaves an overflowing literal pair unfolded, which
    changes its evaluation order: when the non-literal operand and the
    overflowing pair both fail, the two engines may report different
    failures.
- A parameter a statement itself names with the reserved auto-parameter
  prefix reads as a literal here; the prefix is the engine's own and such
  a statement never enters the plan cache.

## Later references

- [ADR-0782](./0782-rewritten-product-refolds-negated-constants.md) models
  the first residual: a product chain these rules rewrite is re-folded
  once with the negation rule widened, so a negation over any number
  constant joins the constant product — `x * -(0.2) * 0.3 * 2` answers
  `-0.012` for `x = 0.1`. The second residual — an overflowing literal
  pair's evaluation order — is modeled by
  [ADR-0783](./0783-regrouped-literal-pair-evaluates-first.md): a
  regrouped product's literal pair evaluates first.
- A later probe of the all-literal shape found the regroup itself
  diverging there: `0.1 * -(0.2) * 0.3 * 2` answers the reference's
  written-order value (`-0.012000000000000002`) while these rules pair
  the literals around the negation (`-0.012`) — recorded as a residual
  of [ADR-0782](./0782-rewritten-product-refolds-negated-constants.md);
  an all-literal chain without a negation keeps its written order on
  both engines.
- [ADR-0788](./0788-duration-scaling-divides-lanes-and-arithmetic-typed-everywhere.md)
  applies this NaN rejection to duration division too: a float zero
  divisor divides each lane, and a zero lane is the NaN rejection.
- [ADR-0790](./0790-duration-overflow-names-its-lanes-and-integer-scaling-is-exact.md)
  records the reference's other duration overflow sentences and moves
  this NaN rejection to the `ArgumentError` class, its text unchanged.
