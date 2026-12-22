---
type: adr
area: engine
claim: dedee1589116d0446f0b02cd8a344c26e2b38c4f
date: 2026-12-08
deciders: MemoryDB maintainers
name: 0823-weighted-shortest-path-dijkstra-procedure
status: accepted
tags:
  - executor
  - pattern-matching
  - procedures
title: Native weighted shortest-path procedure apoc.algo.dijkstra
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0699-compat-callables]]"
---

# 0823: Native weighted shortest-path procedure apoc.algo.dijkstra

## Context

Relate's Cypher `SHORTEST` and `shortestPath()` clauses solve unweighted (unit-hop) shortest-path queries over the graph. Workloads that model routing, supply-chain costs, latency budgets, or weighted similarity networks require minimum-weight paths over numeric relationship properties. Without native Dijkstra support, callers must either materialize all candidate paths and sort by summed edge weight (exponential in path length) or emulate priority-queue relaxation loops externally over multiple round trips.

Unlike the Cypher-body compatibility shims in [ADR-0699](./0699-compat-callables.md), Dijkstra cannot be expressed as a single openCypher statement without a native priority-queue search operator.

## Decision

Register and implement `apoc.algo.dijkstra` as a built-in read procedure backed by `RowProducer::ApocAlgoDijkstra` in the executor:

```cypher
CALL apoc.algo.dijkstra(
  startNode,
  endNode,
  relTypesAndDirections,
  weightPropertyName
  [, defaultWeight]
) YIELD path, weight
```

- **Inputs and filtering:** `startNode` and `endNode` are `NODE` values (`null` or non-existent endpoints yield zero rows; `startNode = endNode` yields one row with a zero-hop `path` and `weight = 0.0`). `relTypesAndDirections` follows APOC's pipe-separated filter grammar (`'ROAD>'`, `'<RAIL'`, `'KNOWS'`, `'ROAD>|RAIL>'`, or `''` for any type and direction). `weightPropertyName` names the relationship property holding a finite, non-negative `INTEGER` or `FLOAT` weight (coerced to `f64`). Optional `defaultWeight` supplies the fallback weight when the property is missing or `null`; omitting it or passing `null` or `NaN` skips unweighted relationships. Negative, non-finite, or non-numeric edge weights fail with a typed argument error.
- **Execution contract:** Runs a binary min-heap Dijkstra search directly over `ExecGraph` adjacency slices (`try_for_each_neighbor_resolved` and `rel_prop`), honoring MVCC snapshot visibility and uncommitted write-scratch overlays without requiring a separate graph projection.
- **Resource and cancellation bounds:** Checks `graph.cancel_tick()` on every popped node so statement deadlines and user cancellations interrupt long searches promptly, and charges heap and frontier map state (`dist`, `prev`, `heap`) through `WorkspaceCharge` ([ADR-0463](./0463-expression-allocation-budget.md)) so tight memory pools refuse cleanly with a capacity error.

## Alternatives considered

- **Custom Cypher syntax extension (e.g. `SHORTEST 1 BY sum(r.cost)`):** Non-standard dialect surface that diverges from Cypher 25 and Neo4j/APOC ecosystems and requires parser, AST, and planner extensions. Rejected in favor of the widely adopted `apoc.algo.dijkstra` procedure signature.
- **Graph Data Science (`gds.shortestPath.dijkstra.*`) projected-graph API:** Requires an in-memory graph catalog projection lifecycle (`gds.graph.project` / `drop`) and separate memory accounting for projected graphs, which is unnecessary overhead for an embedded in-memory engine whose CSR adjacency is already resident. Rejected as overly heavy for direct OLTP/analytical queries.
- **Cypher-body compat shim ([ADR-0699](./0699-compat-callables.md)):** Cannot express priority-queue relaxation in declarative Cypher without exponential path enumeration. Rejected.

## Consequences

- Existing queries and tools that call `CALL apoc.algo.dijkstra(...) YIELD path, weight` run natively inside Relate across all client surfaces (Rust, CLI, Bolt, HTTP, Python, JS, Java, Go, Swift, .NET, WASM) with no external plugin.
- `SHOW PROCEDURES` lists `apoc.algo.dijkstra` with its canonical signature, and `WorkspaceCharge` + `cancel_tick()` bound its memory and runtime identically to other executor operators.
- Negative-weight graphs (Bellman-Ford) and k-shortest weighted paths (Yen's algorithm) remain out of scope for this procedure and may be added as separate procedures in future ADRs.
