---
type: adr
area: engine
claim: 69d6a5122508dad9a798693fb25e014f4a614451
date: 2026-11-28
deciders: Relate maintainers
name: 0722-composable-expand-into
status: proposed
tags:
  - executor
  - pattern-matching
  - perf
title: Composable ExpandInto for bound-both-ends hops
REFERENCES:
  - "[[adr/0350-bound-node-pivot-for-pattern-expansion]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
---

# 0722: Composable ExpandInto for bound-both-ends hops

## Context

When expanding a fixed 1-hop relationship whose destination is already bound by an
earlier clause or prior pattern element (e.g. triangles, common neighbors, or
piped joins), scanning the forward adjacency of a high-degree origin node wastes
work enumerating non-matching neighbors. Monolithic rungs such as `hub_star` and
`hub_join` bypassed this by recognizing specific two-pattern shapes, but bespoke
rungs cannot compose with arbitrary query pipelines and proliferate engine
specializations.

## Decision

Implement composable `ExpandInto` directly inside the general 1-hop expansion
seam (`exec/expand.rs::expand_rel` and `exec/pivot.rs::match_backward`):

1. **Smaller-degree probe:** When `!rp.var_length && min_h == 1 && max_h == 1` and
   the destination node is row-bound (`Binding::Bound(target)`), compare the
   typed adjacency degrees: if `to_deg < from_deg`, scan from `target` in the
   flipped direction (`reversed = true`); otherwise scan from `from`.
2. **O(1) endpoint pre-check:** For each incident edge on the scanned anchor,
   verify whether `rel_ends` connects `from` and `target` in the pattern direction
   before property evaluation or row cloning.
3. **General evaluator reuse:** Matching edges pass through `admit_candidate`
   (with `from` and the forward direction), preserving identical semantics for
   `UsedRels`, pre-bound rel reconciliation, `NodeBytecode` ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)),
   and `WalkTallies`.
4. **Retirement path:** Pairing composable `ExpandInto` with `HashJoin` expresses
   hub-star and hub-join query classes through composable physical operators,
   preparing the retirement and deletion of bespoke hub rungs.
5. **PROFILE metric contract:** Tally `ExpandIntoProbes` and `ExpandIntoReversed`
   per clause, emitted on the wire only when nonzero.

## Alternatives considered

- **Bespoke ExpandInto rung in the match ladder:** Rejected; a top-level rung
  cannot optimize bound-both-ends hops embedded inside larger composite patterns
  or pipeline stages.
- **Dedicated predicate compiler:** Rejected; reusing `admit_candidate` ensures
  complete fidelity with `NodeBytecode` and expression evaluation.

## Consequences

- Bound-both-ends 1-hop expansions run in $O(\min(\text{deg}(u), \text{deg}(v)))$
  rather than $O(\text{deg}(\text{origin}))$.
- Profiling reports actual `ExpandIntoProbes` and `ExpandIntoReversed` metrics.
- Invariants hold across directed, undirected, self-loop, multi-edge, inline
  `WHERE`, `OR`/`NOT` predicate, parameter, and reversed-direction perturbations.
