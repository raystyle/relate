---
type: adr
area: engine
claim: fc9e90f0811ba1c826a9c24b51179274fb2f1b6e
date: 2026-12-12
deciders: Relate maintainers
name: 0911-bounded-trail-walk-edge-visit-budget
status: accepted
tags:
  - executor
  - gpm
  - safety
title: Bounded trail-enumeration edge-visit budget across pattern walkers
REFERENCES:
  - "[[adr/0478-frontier-nfa-qpp-kernel]]"
  - "[[adr/0516-frontier-rearrival-budget-fallthrough]]"
  - "[[adr/0753-frontier-multi-source-bit-parallel-bfs]]"
  - "[[adr/0770-zero-row-ms-bfs-popcount-distinct-fold]]"
---

# 0911: Bounded trail-enumeration edge-visit budget across pattern walkers

## Context

Under openCypher and Cypher 25 trail semantics, an unbounded variable-length
path pattern such as `(a)-[:R]->+(c)` or `(a)-[:R*]->(c)` matches every simple
edge trail (no repeated relationship in a single match). In a `count { ... }`
subquery without `RETURN DISTINCT`:

```cypher
MATCH (a:Node)
RETURN count { (a)-[:R]->+(c) } AS trails
```

the query asks for the exact count of distinct trails. On a dense cyclic graph
such as a directed `K_16` clique (16 nodes, 240 directed edges), the number of
distinct trails exceeds `10^13`. Because `count { ... }` folds rows into a
single integer counter without retaining emitted rows, neither the output-row
memory limit nor a downstream `LIMIT` stops the walk, and the query previously
ran without bound until cancelled.

The frontier NFA and multi-source BFS kernels
([ADR-0478](./0478-frontier-nfa-qpp-kernel.md),
[ADR-0516](./0516-frontier-rearrival-budget-fallthrough.md),
[ADR-0753](./0753-frontier-multi-source-bit-parallel-bfs.md),
[ADR-0770](./0770-zero-row-ms-bfs-popcount-distinct-fold.md)) already enforce
an explicit edge-visit budget (`FRONTIER_WALK_BUDGET = 10_000_000`) and fail
promptly with `ErrorKind::WalkBudgetExceeded`, while distinct-endpoint folds
such as `count { MATCH (a)-[:R]->+(c) RETURN DISTINCT c }` execute in
pair-bounded frontier BFS and answer in milliseconds even on dense cliques.
The trail-enumerating pattern walkers (`gpm::WalkMachine` and
`pattern_walk::walk_var_length`), however, had no edge-visit budget.

## Decision

1. **Preserve exact Cypher 25 trail semantics.** `count { (a)-[:R]->+(c) }`
   and `count { (a)-[:R*]->(c) }` continue to count exact edge-distinct trails
   (not distinct endpoints) whenever the walk fits within the budget. Callers
   that want distinct reachable endpoints express that explicitly via
   `count { MATCH (a)-[:R]->+(c) RETURN DISTINCT c }`, which executes in
   pair-bounded frontier BFS.
2. **Single canonical walk budget (`WALK_BUDGET = 10_000_000`).**
   Define `WALK_BUDGET = 10_000_000` and `TrailWalkBudget` in `pattern_walk`
   (shared with `FRONTIER_WALK_BUDGET` for pair-bounded frontier BFS and
   MS-BFS). Both `gpm::WalkMachine` (quantified path patterns and general GPM
   walks) and `pattern_walk::walk_var_length` (legacy variable-length
   expansions) enforce `TrailWalkBudget` per start-state walk, resetting the
   counter at the start of each walk (`WalkMachine::run`).
3. **Authored refusal on budget exhaustion.** Each candidate edge inspected in
   `gpm::WalkMachine` (`RelPhase::Loop`) and `pattern_walk::walk_var_length`
   charges `TrailWalkBudget`. When the counter exceeds `WALK_BUDGET`, the
   walker aborts immediately with `ErrorKind::WalkBudgetExceeded`, naming the
   budget and directing callers toward an upper hop bound or `RETURN DISTINCT`
   when only distinct endpoints are needed.

## Consequences

- Exact trail counts on acyclic graphs, diamonds, and small cycles are
  unchanged.
- `count { MATCH (a)-[:R]->+(c) RETURN DISTINCT c }` continues to terminate in
  pair-bounded time and `PROFILE` db hits on dense cyclic graphs.
- Unbounded trail enumeration over cyclic explosions — including zero-row
  filtered walks (`WHERE ...`) where memory limits never trigger — terminates
  deterministically in seconds with `ErrorKind::WalkBudgetExceeded` instead of
  hanging indefinitely.
- One carrier (`pattern_walk::TrailWalkBudget` / `WALK_BUDGET`) governs
  DFS trail-enumeration budgeting across both trail-walking engines; raising or
  configuring it later requires changing only one definition.
