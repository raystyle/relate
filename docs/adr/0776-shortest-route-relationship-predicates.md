---
type: adr
area: engine
claim: 70fca27316149dcff4b6985fa5586a655cad328e
date: 2026-12-04
deciders: Relate maintainers
name: 0776-shortest-route-relationship-predicates
status: accepted
tags:
  - executor
  - pattern-matching
  - perf
title: Relationship predicates ride the shortest-route search
REFERENCES:
  - "[[adr/0186-match-clause-shortest-path-bfs]]"
  - "[[adr/0189-shared-shortest-path-search]]"
  - "[[adr/0556-shortest-route-pair-search-for-seekable-endpoints]]"
  - "[[adr/0568-shortest-selectors-as-physical-operators]]"
  - "[[adr/0600-keyword-selector-where-is-a-post-filter]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
---

# ADR-0776: Relationship predicates ride the shortest-route search

## Context

The shortest route ([ADR-0186](./0186-match-clause-shortest-path-bfs.md))
answers routed selector patterns with breadth-first search over the
pattern's relationship types. Its routed shape excludes relationship
property maps and inline relationship `WHERE`, so a quantified pattern
that filters its relationships — `-[r:R WHERE r.k IN $skip]->{m,n}` —
declines to the enumerate-then-select fallback. Under a selector that
fallback has no early exit: it materialises every trail and selects
afterwards, so the cost is exponential in the hop bound whatever the
predicate's selectivity. An always-true predicate is enough to take a
150-node chain query from milliseconds to beyond a minute.

The exclusion reaches the function spellings sideways:
`allShortestPaths(...)` with a clause `WHERE` that is a universal
per-relationship fold — `none(r IN relationships(p) WHERE …)` — rides the
filtered arm, which decides such a predicate only at completed trails;
when the fold leaves no route, the walk enumerates the whole trail space
to prove it.

Both fallback check sites already give these predicates universal
per-relationship semantics: the walk admits each candidate edge with the
variable bound to that one relationship, and the completion check rebinds
the variable to each trail member in turn. A predicate over one
relationship never reads path state.

## Decision

1. The routed shape admits a relationship pattern's property map and
   inline `WHERE` when their free variables are the relationship's own
   and already-bound names. The route compiles them once into a
   per-relationship admission, memoised per route; undecidable shapes
   (a later pattern's variable, the path variable, a prebound
   relationship variable) keep the fallback, as today.
2. The admission is consulted in the shared hop reader every search
   reads, so each search — the layered DAG, the bidirectional pair
   search, the multi-source sweep, the length-class walk, the filtered
   trail walk — applies it during the search. Breadth-first over
   admitted relationships sees each node once. The pair partition's
   reach cache keys on the admission's row-invariance: a
   parameter-only admission stays cacheable across rows, one that reads
   the row keys per route.
3. The function spellings' clause conjuncts that are universal
   per-relationship folds (`none`/`all` over `relationships(p)` or the
   pattern's relationship-list variable, body reading only the fold
   variable and bound names) lower into the same admission and leave the
   search filter; conjuncts that do not lower keep the filtered arm,
   composing beside the admission. Keyword selectors keep [ADR-0600](./0600-keyword-selector-where-is-a-post-filter.md)'s
   post-filter — lowering under them would change which paths are
   selected, not just how fast.
4. The admission consumes the canonical per-relationship admissions —
   the pattern-property evaluator and the general tree evaluator, the
   same helpers the fallback's per-edge check reads. No predicate
   compiler is added; [ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md) stays node-side (the memo pays each
   relationship once per route, so per-candidate compilation has no win
   to buy).

Executor gate: (a) no composable physical operator expresses a shortest
search over a predicate-defined edge set — Expand/Filter enumerate
trails, and the shortest-path engine is the existing rung for the
selector family ([ADR-0568](./0568-shortest-selectors-as-physical-operators.md));
(b) no rung is added or retired — this removes a decline from that rung,
shrinking the enumeration fallback's territory; (c) the general evaluator
serves the admission, no new subset; (d) the target spellings and their
perturbations (inline versus clause `WHERE`, property map versus `WHERE`,
empty versus non-empty parameter list, always-true predicate, reversed
direction, `any` in place of `none`) are pinned to the route with
parity against the forced fallback.

## Alternatives considered

- **Widen the frontier NFA's guards to carry relationship predicates.**
  Rejected: selector clauses never enter the NFA; the route is where
  these spellings are served.
- **A rel-side bytecode compiler.** Rejected for now: the per-route memo
  evaluates each relationship at most once, so [ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)'s
  per-candidate win case does not arise.
- **Lower whole-path predicates into the search generally.** Rejected:
  only a universal per-relationship fold is equivalent to edge
  admission; anything else (`any`, `length(p)`, a fold over `nodes(p)`)
  would change which trail is shortest.

## Consequences

- A predicate-carrying quantified hop answers in search time on routed
  shapes; the chain query above goes from beyond a minute to
  milliseconds, and the no-route case proves unreachability by search
  exhaustion of the admitted component, not by enumerating trails.
- The fallback keeps every shape it serves today — including
  undecidable, prebound and multi-relationship patterns — with identical
  answers: both engines check the same per-relationship predicate.
- [ADR-0186](./0186-match-clause-shortest-path-bfs.md)'s routed-shape
  exclusion of relationship property maps and inline relationship
  `WHERE` is lifted by this decision; its clause-`WHERE` handling was
  already narrowed by [ADR-0600](./0600-keyword-selector-where-is-a-post-filter.md).
- The sink's residual re-applies lowered conjuncts to every emitted row,
  so a lowering that misjudges a fold costs time, never a row.
