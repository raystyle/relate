---
type: adr
area: engine
claim: 4263ab8d961f49f1b3def5d59689fb0713db67c6
date: 2026-12-08
deciders: MemoryDB maintainers
name: 0833-cross-clause-cartesian-shortest-path-fusion
status: accepted
tags:
  - executor
  - pattern-matching
  - shortest-path
title: Cross-clause fusion of Cartesian MATCH into trail-free shortest-path BFS fan
REFERENCES:
  - "[[adr/0186-match-clause-shortest-path-bfs]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0612-batch-the-shortest-fan-with-a-multi-source-sweep]]"
---

# 0833: Cross-clause fusion of Cartesian MATCH into trail-free shortest-path BFS fan

## Context

All-pairs shortest-path queries in openCypher are commonly written as two consecutive `MATCH` clauses:

```cypher
MATCH (p:Prompt), (n) WHERE n <> p
MATCH path = shortestPath((p)-[*1..k]-(n))
RETURN count(*) AS pairs, sum(length(path)) AS hops
```

Authors write the two-`MATCH` form because legacy `shortestPath()` requires a pre-search `n <> p` guard to avoid `ShortestPathCommonEndNodes` (`51N23`) when `p` and `n` bind the same node. Evaluated clause-by-clause, the first `MATCH` enumerates the full `|P| × |N|` Cartesian product (millions of pairs on a 5k-node graph) and feeds each pair into `shortest_route`, even though almost all pairs are unreachable within `k` hops. Meanwhile, the trail-free shortest-path fold (`try_fold_shortest_return`) and 64-lane bit-parallel multi-source BFS fan ([ADR-0612](./0612-batch-the-shortest-fan-with-a-multi-source-sweep.md)) already solve single-`MATCH` unbound shortest-path fans without constructing trails or materializing pairs.

## Decision

Extend `try_fold_shortest_return` with a cross-clause fusion path (`cross_clause_fan.rs`) that recognizes:

1. `clauses[0]`: a non-`OPTIONAL`, non-`SEARCH` `MATCH` (`DIFFERENT RELATIONSHIPS`) consisting of exactly two plain single-node patterns binding distinct fresh variables `(a)` and `(b)`.
2. `clauses[1]`: a non-`OPTIONAL`, non-`SEARCH` `MATCH` (`DIFFERENT RELATIONSHIPS`) containing a single routed shortest-path pattern whose two endpoints are `(a)` and `(b)` (in either order).
3. `clauses[2..]`: a `RETURN` tail accepted by `ReturnPlan::compile` (counts, `length(path)` aggregates/projections, endpoint expressions — no trail/relationship materialization).

When eligible:

- **Endpoint merge:** Merge `(a)` and `(b)`'s labels, properties, and single-variable `WHERE` predicates from `clauses[0]` onto the corresponding endpoints of a cloned `PathPattern` (declining if either endpoint carries conflicting properties/label expressions on `clauses[1]`).
- **`51N23` preservation:** If `clauses[1]` uses the function spelling (`shortestPath` / `allShortestPaths`), admit the fusion only when `clauses[0]`'s `WHERE` explicitly forbids `a = b` (`a <> b`, `b <> a`, or `NOT (a = b)`). Because `clauses[0]` already excluded identical endpoints before `shortestPath`, clear `is_shortest_path_function` on the fused pattern while keeping the `a <> b` conjunct in the residual filter so self-pairs are skipped without raising `51N23`. Keyword selectors (`ANY SHORTEST`, `ALL SHORTEST`, `SHORTEST 1`, `SHORTEST 1 GROUP`) are admitted unconditionally.
- **Execution:** Run `run_counted_route` over the fused pattern (which anchors on the smaller endpoint side and uses the 64-lane multi-source BFS fan) and advance `FoldedReturn::consumed_after` by `+1` to swallow both `MATCH` clauses and the `RETURN` tail.

## Consequences

- Peak memory scales with per-source reached nodes instead of `|A| × |B|` pairs ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).
- All-pairs bounded shortest-path queries (`k = 1`, `k = 3`, filtered subsets) execute in a single multi-source BFS sweep over the smaller endpoint label instead of enumerating the Cartesian product.
- Any shape outside the guard (e.g., `shortestPath` without `a <> b`, non-`ReturnPlan` consumers needing full `Path` values, or conflicting endpoint predicates) declines cleanly to the existing clause-by-clause path.
