---
type: adr
area: engine
claim: 1a75266770add340116ee008dad05792fd913f07
date: 2026-12-01
deciders: Relate maintainers
name: 0749-wcoj-multi-way-csr-intersect
status: accepted
tags:
  - executor
  - observability
  - pattern-matching
  - perf
  - planner
title: Composable WCOJ Multi-Way CSR Intersect for Cyclic Patterns
REFERENCES:
  - "[[adr/0218-stats-based-match-orientation]]"
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0722-composable-expand-into]]"
  - "[[adr/0725-composable-hash-join-and-semimasker]]"
  - "[[adr/0737-planner-owned-cost-based-match-strategy]]"
---

# 0749: Composable WCOJ Multi-Way CSR Intersect for Cyclic Patterns

## Context

Cyclic fixed-length graph patterns — triangles
(`MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(c)-[:KNOWS]->(a)` and comma-separated
`MATCH (a)-[:KNOWS]->(b), (b)-[:KNOWS]->(c), (a)-[:KNOWS]->(c)`), 4-cycles,
squares, diamonds, and cliques — suffer from intermediate blowup under binary
joins and hop-by-hop expansion. Expanding open paths before checking closure
materializes $O(E^{3/2})$ or $O(N \cdot d^2)$ intermediate bindings even when
the closing vertex belongs to the intersection of $k \ge 2$ already-bound
neighbors' adjacency lists.

Worst-Case Optimal Join (WCOJ) closes each vertex against all of its
already-bound neighbors simultaneously via multi-way sorted adjacency
intersection starting from the smallest-degree list, bounding work by the AGM
bound and avoiding redundant store walks on high-degree hubs.

## Decision

1. **Planner-owned `MatchStrategy::WcojIntersect` and shared cycle decomposition.**
   - Add `MatchStrategy::WcojIntersect` to `relate-planner` and render
     `strategy: WcojIntersect` in `EXPLAIN` / `PROFILE` plan details
     ([ADR-0737](./0737-planner-owned-cost-based-match-strategy.md),
     [ADR-0344](./0344-query-plan-node-tree-and-per-operator-metrics.md)).
   - Place the cyclic pattern-graph analyzer and greedy vertex-ordering
     planner in `relate-planner` so `EXPLAIN` and execution share one
     canonical eligibility predicate and variable elimination order:
     - Admits connected fixed-length `MATCH` clauses (single-path or
       comma-separated) with $|V| \ge 3$, $|E| \ge 3$, at least one closing
       vertex adjacent to $\ge 2$ distinct already-bound neighbors, static
       node labels, static relationship types, no relationship property or
       inline relationship `WHERE` filters, no path variable (`p = ...`), no
       pre-bound scope variables, and no unbound `WHERE` variable references.
     - Orders vertices starting from the lowest estimated cardinality vertex
       ([ADR-0218](./0218-stats-based-match-orientation.md)), then greedily
       picks the unplaced vertex with the most backward edges to already-bound
       vertices so cycles close as early as possible.
     - Supports both `DIFFERENT RELATIONSHIPS` and `REPEATABLE ELEMENTS`.

2. **Composable multi-way sorted CSR `Intersect` operator (`exec/join/intersect.rs`).**
   - Materializes per-query sorted `(peer: NodeId, rid: RelId)` adjacency
     slices lazily through `ExecGraph::try_for_each_hop_resolved`, which
     uniformly enforces snapshot visibility, write-overlay additions and
     deletions, and undirected self-loop deduplication.
   - Charges cached adjacency lists to the workspace pool
     ([ADR-0463](./0463-bounded-memory-workspace-pool.md)) with a hard entry
     cap so peak memory remains bounded; entries beyond the cap use a
     per-level reusable scratch buffer.
   - Orders the $k \ge 2$ backward neighbor lists by approximate degree
     ascending before loading (short-circuiting immediately on an empty list)
     and intersects sorted slices by iterating distinct peer runs of the
     smallest list and galloping (exponential search + binary search) into
     the remaining $k - 1$ lists in $O(d_{\min} \log(d_{\max} / d_{\min}))$.
   - Evaluates all single-node labels and predicates via `InternedLabels` and
     `NodeBytecode` (`PreparedBytecode`,
     [ADR-0720](./0720-node-bytecode-predicate-evaluator.md)) — never a
     bespoke predicate subset — and checks any multi-variable residual `WHERE`
     conjuncts through the canonical evaluator.

3. **Exact Cypher multiplicity, parallel edges, and streaming modes.**
   - Contiguous `(peer, rid)` runs preserve every parallel edge between two
     vertices.
   - Under `DIFFERENT RELATIONSHIPS`, relationship uniqueness excludes both
     already-used relationships in the current lineage and duplicate
     assignments across parallel backward/self-loop edges (including when two
     pattern variables bind to the same graph node). Under
     `REPEATABLE ELEMENTS`, the full Cartesian multiplicity is preserved.
   - **Counting mode:** For ungrouped `RETURN count(*)` / `RETURN count(v)`
     with no residual multi-variable `WHERE`, accumulates exact closing
     multiplicity directly without allocating `Row`s.
   - **Row-emitting mode:** Streams matched rows directly into `MatchTail`
     (`SinkProjection`, streaming `RowFold`, and `MatchCap` early halt) with
     per-row `retain_bytes` charging and periodic `cancel_tick()` checks
     ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).

## Alternatives considered

- **Maintaining persistent `NodeId`-sorted CSR copies inside `Graph`:**
  Rejected for this change; `Graph` adjacency chunks are already ordered by
  timestamp for write/compaction efficiency, and a bounded per-query lazy
  sorted CSR cache amortizes hub reads without altering storage layout or
  write-path memory footprint.
- **Adding a bespoke triangle-only fast path:** Rejected under the
  generalize-before-specializing policy; a general $k$-way vertex-ordered
  `Intersect` operator handles triangles, 4-cycles, diamonds, cliques, and
  cycles with pendant edges uniformly.
