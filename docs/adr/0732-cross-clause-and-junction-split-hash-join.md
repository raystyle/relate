---
type: adr
area: engine
claim: e010917fe8496763567f1133dce7453ded966ead
date: 2026-11-29
deciders: Relate maintainers
name: 0732-cross-clause-and-junction-split-hash-join
status: proposed
tags:
  - executor
  - pattern-matching
  - perf
title: Cross-Clause and Junction-Split HashJoin with Retirement of HubStar
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0473-contracted-traversal-kernels]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0725-composable-hash-join-and-semimasker]]"
SUPERSEDES:
  - "[[adr/0473-contracted-traversal-kernels]]"
---

# 0732: Cross-Clause and Junction-Split HashJoin with Retirement of HubStar

## Context

The engine formerly dispatched two-pattern hub intersections to a bespoke traversal kernel
(`HubStar`, [ADR-0473](./0473-contracted-traversal-kernels.md)). With composable `HashJoin`
and `SemiMask` SIP ([ADR-0725](./0725-composable-hash-join-and-semimasker.md)), all `HubStar`
shapes (open stars, shared terminals via `JoinKey::Multi`, cross-side relationship uniqueness
via `UsedRels`, and multiplicity projection via `BuildTable::Multiplicity`) are expressed by
composable physical operators. In accordance with the general code policy to retire bespoke
fast-path kernels when composable operators subsume them, `HubStar` is ready for deletion.

Furthermore, queries with `MATCH ... WITH ... MATCH` boundaries (such as `SNW q7`) previously
re-expanded the second pattern for every row emitted by the preceding clause, incurring
quadratic traversal cost when input cardinality was large. Similarly, queries combining fixed
and variable-length/quantified path pattern (QPP) legs meeting at a junction node (such as
`SNW q3`/`q4`) suffered from repeated traversal across shared junction nodes.

## Decision

1. **Retire `HubStar` traversal kernel:**
   - Remove `exec/kernels/hub_star.rs` (-611 LOC).
   - Delete `Contract::HubStar`, `KernelRung::HubStar`, `compile_hub_star`, and associated wire/metrics variants.
   - Verify that `HashJoin` with cheapest-start orientation on side B covers all prior `HubStar` workloads with identical correctness and memory discipline.

2. **Cross-clause `HashJoin` and `SemiMask` SIP across `MATCH ... WITH ... MATCH`:**
   - Detect when input rows bind node variables in a subsequent `MATCH` clause and row count exceeds `HASH_JOIN_MIN_SIDE_ROWS`.
   - Gate execution with a cost model comparing nested-loop expansion against single pattern evaluation + row stream cost.
   - Construct a `SemiMask` over the primary join variable from input rows and push it into pattern candidate generation.
   - Evaluate the pattern once into `BuildTable::Multiplicity` when downstream projections omit internal variables, or `BuildTable::Rows` under `WorkspaceCharge` ([ADR-0463](./0463-expression-allocation-budget.md)).
   - Stream input rows, probing the build table and emitting joined rows directly without unbounded intermediate buffering ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).

3. **Junction-split `HashJoin` over variable-length and Frontier NFA legs:**
   - Split single patterns at junction node $c$ separating fixed leg $L_{\text{fixed}}$ and var-length leg $L_{\text{var}}$.
   - Enforce soundness guards: var-length predicates must be independent of outer fixed variables, relationship types must be disjoint for multiplicity mode, and exact path multiplicities must be preserved.
   - Evaluate $L_{\text{var}}$ once into `BuildTable` keyed on $c$, construct `SemiMask` over $c$, and stream $L_{\text{fixed}}$ probing the build table.

## Consequences

- Deletes 611 LOC of bespoke traversal kernel code from `relate-executor`.
- Subsumes per-start memoization of quantified expansions via composable physical operators, passing 100% of the differential equivalence test harness.
- Eliminates quadratic re-expansion across multi-clause boundaries in social and benchmark queries (`SNW q7`).
- Reports real build, probe, and semi-mask rejection tallies in `PROFILE` records.
