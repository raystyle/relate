---
type: adr
area: engine
claim: d9aff2c7b61b3e4f36ce1d7068d591cbaa1c93e2
date: 2026-12-08
deciders: MemoryDB maintainers
name: 0825-formal-verification-query-engine-invariants
status: proposed
tags:
  - executor
  - planner
  - verification
title: Formal verification of query-engine operator invariants
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0722-composable-expand-into]]"
---

# 0825: Formal verification of query-engine operator invariants

## Context

Relate's query engine combines composable physical operators (`NodeBytecode`, `ExpandInto`, `HashJoin`, `SemiMasker`, morsel pipelines), degree-weighted bidirectional shortest-path search, and post-bind planner rewrites (`fold_where`, `reverse_path`, `push_match_where_down`). Example-based tests and property-based differential tests catch regressions on sampled inputs, but subtle edge cases in 3-valued Cypher boolean logic, self-loop / multi-edge adjacency symmetry, floating-point cost estimators, and bidirectional BFS stopping conditions benefit from mechanical bounded verification.

## Decision

Adopt a two-layer formal verification program for core query-engine invariants, scoped so verification stays maintainable and bounded in CI:

1. **Rust bounded model checking with Kani (`#[cfg(kani)]` harnesses in-crate):**
   - **`NodeBytecode` VM** ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)): prove stack safety (no underflow/overflow within the 512-op / 32-depth cap), termination, 3-valued Cypher boolean equivalence (`true` / `false` / `null`) against tree evaluation, and lazy-prepare error-presence invariance (zero candidates visited implies zero constant-eval errors).
   - **`ExpandInto`** ([ADR-0722](./0722-composable-expand-into.md)): prove exact multiset equivalence between forward and reversed adjacency scans across `Direction::{Out, In, Both}`, parallel multi-edges, and self-loops (`from == target`, no double-counting or drops).
   - **Cost and cardinality estimators** (`frontier_cost`, `KeyStats`): prove absence of `NaN`, division-by-zero, overflow, and monotonicity / occupancy-floor invariants.
   - **Relationship-isomorphism trails (`UsedRels`)**: prove uniqueness and exactness across fixed and variable-length hops.
2. **State-machine model checking with Stateright (or TLA+):**
   - **Degree-weighted bidirectional BFS** (`shortest/{pair,layered}`, `shortest_route`): verify termination, optimality of the meet-in-the-middle stopping condition under arbitrary degree-weighted side switching, and soundness of 1-hop QPP interior-node pruning.
   - **Streaming and bounded-memory contracts** ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md), [ADR-0463](./0463-expression-allocation-budget.md)): check that non-breaker operators keep `O(1)` / `O(morsel)` retained memory and breakers charge retained memory monotonically under cancellation.
3. **CI runtime budget and workflow:**
   - Kani harnesses compile-check under `#[cfg(kani)]` without affecting default `cargo test` builds.
   - A dedicated non-blocking-until-green nightly (and opt-in PR-labeled) CI workflow runs the Kani suite with a hard 15-minute wall-clock budget and deterministic unwind bounds.
   - Any new composable physical operator (`HashJoin`, `SemiMasker`, morsel `DataChunk`) ships at least one bounded invariant harness alongside its differential tests.

## Consequences

- Core operator invariants are verified exhaustively up to bounded input sizes rather than only on hand-picked examples.
- Keeping Kani harnesses behind `#[cfg(kani)]` adds zero compile-time or binary-size cost to product builds or standard PR test lanes.
- Installing and pinning a single Kani toolchain version in the verification CI workflow is a prerequisite before flipping this ADR to `accepted`.
