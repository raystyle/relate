---
type: adr
area: cypher
claim: c799b692389ed8d1d0354a9e6e44e6624925c2fa
date: 2026-12-04
deciders: Relate maintainers
name: 0782-rewritten-product-refolds-negated-constants
status: accepted
tags:
  - conformance
  - dialect
  - semantics
title: A product chain the regroup rewrites is re-folded, so a negated number constant joins the constant product
REFERENCES:
  - "[[adr/0503-template-keyed-plan-cache]]"
  - "[[adr/0779-number-literal-chain-regroup]]"
---

# ADR-0782: A product chain the regroup rewrites is re-folded, so a negated number constant joins the constant product

## Context

[ADR-0779](./0779-number-literal-chain-regroup.md) lowered a product of
number literals in the reference engine's regrouped form and recorded a
residual: the reference re-runs its folding pass over a subtree its
rules have just rewritten, and the regroup did not model that second
pass. The mechanics matter for one shape. The reference rewrites a unary
minus over a parenthesized number to a subtraction from zero, and its
first pass leaves that subtraction unfolded — a negated parenthesized
float is not a constant to the product rules. But over a product the
pass has just rewritten, the re-run meets the subtraction as an ordinary
operand over two constants and folds it to a literal: the negated number
is a constant on the second pass where it was not one on the first, and
it joins the chain's constant product.

Probed with a variable binding (`x = 0.1`), every first-pass shape
ADR-0779 verified keeps its answer — a chain whose rules never fire is
never re-folded. The divergence appears exactly when the rules rewrite
the chain with a negated float still inside it:

| Expression | Reference | First pass alone |
| --- | --- | --- |
| `x * -(0.2) * 0.3 * 2` | `-0.012` | `-0.012000000000000002` |
| `x * -(0.2) * 0.3` | `-0.006000000000000001` | `-0.006000000000000001` |

The second row keeps the written order on both engines: the chain offers
the rules nothing to rewrite, no re-run happens, and `-(0.2)` stays the
unfolded negation. In the first row the trailing `* 2` pairs with `0.3`
on the first pass; that rewrite triggers the re-run, and on it `-(0.2)`
has become a literal, so the chain regroups further to
`x * (-(0.2) * (0.3 * 2))`. The re-fold's own perturbations were probed
live alongside (the same engine, 2026.10.2, an empty database): the
commuted, doubled-minus and parenthesized-sum twins of the first row
answer the values the re-folded grouping computes, and the unrewritten
controls keep the first-pass reading.

## Decision

1. **A chain the rules rewrite is re-folded once.** The front end's
   lowering of `*` applies ADR-0779's product rules and notes whether
   either rule fired anywhere in the chain — a constant left operand
   commuted right, or a constant pair extracted. When one did, the
   folded chain is re-read with the negation rule widened — a negation
   over any number constant is the constant it has become, because the
   reference's rewrite to a subtraction from zero, folded on the re-run,
   makes it a literal — and the product rules run again over that
   reading, cascading as the rules themselves do. A chain the rules
   leave alone never reaches the second pass and keeps the first-pass
   reading throughout.

2. **The re-read is structural, like the rewrite it extends.** Nothing
   folds a value at lowering: the widened rule classifies a negation
   over a number constant as that constant's kind and re-derives the
   products' kinds from it, so the regrouped constant subtree evaluates
   at run time to exactly the value the reference's fold computes — the
   subtraction from zero a negation rewrites to evaluates to the same
   number the negation does, outside the sign of zero. A number
   auto-parameter ([ADR-0503](./0503-template-keyed-plan-cache.md)) reads
   as the literal it stands for on the re-fold too, so the parameterized
   compile, the template hit and the uncached compile re-fold alike; a
   caller's own parameter is a constant on neither pass.

3. **Everything else is unchanged.** The negation of an integer constant
   was already a constant on the first pass and stays one; a variable
   between the negation and the chain's other constants blocks the join
   exactly as it blocks a literal, on the re-fold as on the first pass;
   and no operator but `*` regroups or re-folds.

## Alternatives considered

- **Keep the first-pass reading and record the divergence** (the
  residual ADR-0779 carried). The answers differ from the reference on
  ordinary products — the ticket case differs in the last digits — with
  no way for a query author to tell which engine is right. Rejected: the
  dialect follows the reference's answers.
- **Re-run the whole folding pass to a fixed point.** The reference
  re-runs again whenever its re-run rewrote, in principle without bound.
  Here one re-read reaches the same trees for every negation of a
  constant: the widened rule is stable — re-reading its own result
  classifies every leaf the same way — and the rules' cascade settles,
  so further passes change nothing. Rejected as indistinguishable in
  the tree and costlier to compute.
- **Rewrite the negation to a subtraction from zero and let the chain's
  rules fold it.** Faithful to the reference's mechanism, but the
  subtraction is observable wherever a negation appears outside a
  rewritten product (`-z` answers `0.0` for `z = 0.0` where the negation
  answers `-0.0`) — the recorded divergence ADR-0779 already scopes out
  of the regroup. Rejected: each observable change gets its own
  decision; this one changes only the product chain's grouping.

## Consequences

- A rewritten product carrying a negated number constant answers the
  reference's values: `x * -(0.2) * 0.3 * 2` answers `-0.012` for
  `x = 0.1`, and its commuted, doubled-minus and parenthesized-sum twins
  answer the values the re-folded grouping computes (probed live, the
  same reference release family).
- ADR-0779's first recorded residual is resolved; its Later references
  note names this ADR. The second recorded residual — an overflowing
  literal pair's evaluation order — is untouched.
- Two residuals remain, both probed and recorded rather than modeled:
  - The sign of zero keeps the recorded `-z` divergence: the reference's
    subtraction from zero folds `-(0.0)` to `+0.0` where the negation
    keeps `-0.0`, so `x * -(0.0) * 0.3 * 2` answers `-0.0` there for
    `x = -1.0` and `0.0` here.
  - An all-literal chain carrying a negated float keeps its first-pass
    pairing here (`0.1 * -(0.2) * 0.3 * 2` answers `-0.012`), where the
    reference's re-run folds the all-constant chain in place and answers
    its written-order value (`-0.012000000000000002`). An all-literal
    chain without a negation keeps its written order on both engines.
- The verified shapes are pinned with the first-pass controls in the
  front end's lowering tests and the engine's integration suite,
  including the residuals above as no-drift pins.
