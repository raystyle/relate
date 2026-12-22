---
type: adr
area: engine
claim: b671449a247dc07b9a7acec8a599c0e4ba431f90
name: 0812-shortest-path-count-and-length-consumer
status: accepted
tags:
  - pattern-matching
title: Consumer-aware shortest-path counting and length projection without trail construction
REFERENCES:
  - "[[adr/0186-match-clause-shortest-path-bfs]]"
  - "[[adr/0189-shared-shortest-path-search]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0523-frontier-walk-count-consumer]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0601-bidirectional-all-shortest-pair-search]]"
  - "[[adr/0607-route-shortest-k-and-groups-by-class]]"
  - "[[adr/0612-batch-the-shortest-fan-with-a-multi-source-sweep]]"
---

# ADR-0812: Consumer-aware shortest-path counting and length projection without trail construction

## Context

The shortest-path engine ([ADR-0186](./0186-match-clause-shortest-path-bfs.md), [ADR-0189](./0189-shared-shortest-path-search.md), [ADR-0601](./0601-bidirectional-all-shortest-pair-search.md), [ADR-0607](./0607-route-shortest-k-and-groups-by-class.md), [ADR-0612](./0612-batch-the-shortest-fan-with-a-multi-source-sweep.md)) previously had only one output contract: reconstruct every selected trail as `Vec<RelId>`, materialize `Value::Path` when the pattern is named, and offer one row per trail to the sink.

Queries that only count shortest paths or inspect their lengths — `RETURN count(*)`, `RETURN length(p)`, `RETURN length(p), count(*)`, `RETURN min(length(p)), max(length(p))`, `RETURN sum(length(p)), avg(length(p))` — paid the full cost of trail enumeration and `Path` materialization even though no consumer ever inspects a path's interior nodes or relationships. On layered diamond graphs or dense subgraphs where `allShortestPaths` / `ALL SHORTEST` has `2^k` shortest paths between a pair, enumerating every trail is exponential in path length and exhausts memory or time, even though the BFS predecessor DAG has size `O(|V_dag| + |E_dag|)`.

Existing composable physical operators (`Scan`, `Filter`, `Expand`, `ExpandInto`, `HashJoin`, `SemiMasker`, `Aggregate`) operate row-by-row over materialized bindings and cannot compute shortest-path multiplicity over a predecessor DAG without enumerating one row per trail. Extending the shortest-path engine itself with a consumer-aware `(row, depth, count)` mode — the shortest-path counterpart to [ADR-0523](./0523-frontier-walk-count-consumer.md) for the frontier engine — avoids adding an ad-hoc pattern rung while keeping all shortest-path execution inside the existing shortest-path engine.

## Decision

1. **Trail-free search primitives in `relate-executor/src/shortest/`.**
   - `Dag::count_ways` counts shortest paths from the DAG's origin to any reached target using iterative post-order dynamic programming (`ways[origin] = 1`, `ways[v] = sum_{(u, _rid) in preds(v)} ways[u]`) with memoization charged to the workspace budget ([ADR-0463](./0463-expression-allocation-budget.md)) and cancellation ticks per frame. Parallel edges between the same `(u, v)` pair occupy distinct entries in the predecessor lists and naturally contribute their exact multiplicity.
   - `Search::all_shortest_count` shares the bidirectional layered BFS meet of `Search::all_shortest_trails` ([ADR-0601](./0601-bidirectional-all-shortest-pair-search.md)) and sums `ways_start[at] * ways_end[at]` across the meeting nodes in `O(|V_dag| + |E_dag|)`.
   - `Search::pair_count` dispatches `all_shortest_count` for all-path searches and distance-only shallow/bidirectional BFS (`count = 1`, no `Vec<RelId>` allocation) for single-path searches.
   - `Search::closed_count` counts shortest closed trails without reconstructing trails.
   - `Layer::count_and_depth` computes `(depth, count)` for single-source fans, sharing one memo table per origin so the entire fan's counting stays `O(|V_dag| + |E_dag|)`.
   - Exact counts accumulate in `u128`; overflow returns `CountOutcome::Overflow`, which cleanly declines to the trail-constructing path.

2. **Consumer-aware driver and fold in `shortest_route/`.**
   - `counted.rs` drives `Route` in trail-free mode, emitting `(bound_endpoint_row, depth, count)` partitions across pair, loop, per-origin fan, batched multi-source sweep (where single-path sweeps read `depth` directly from `sweep_levels` with no per-pair BFS), and `SHORTEST k` / `SHORTEST k GROUPS` (counting trails per length class via `ClassWalk` without tie-break heap retention or `Path` construction).
   - `fold.rs` (`try_fold_shortest_return`) connects `MATCH` clauses with a shortest-path pattern (and optional sibling single-node patterns) paired with an aggregate or plain `RETURN` that reads only endpoint/entering-row expressions, `count(*)` / `count(p)`, and/or `length(p)` / `size(relationships(p))` / `size(nodes(p))`. Rewritten length expressions bind a synthetic integer variable to `depth` and evaluate through the standard expression evaluator.
   - Any consumer that reads `p`, `nodes(p)`, `relationships(p)`, `count(DISTINCT p)`, a relationship variable, a QPP inner variable, or any unlowered path-dependent `WHERE` predicate declines cleanly before emitting any row.
   - Mid-pipeline `fold_would_take` probes claim only all-path selectors so upstream Cartesian products feeding single-path shortest selectors continue streaming in bounded batches ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).

## Consequences

- `allShortestPaths` / `ALL SHORTEST` / `SHORTEST 1 GROUP` count and length queries run in `O(|V_dag| + |E_dag|)` regardless of path multiplicity, handling millions or quintillions of shortest paths in milliseconds without enumerating trails.
- `shortestPath` / `ANY SHORTEST` / `SHORTEST 1` / `SHORTEST k` length and count queries bypass `Vec<RelId>` trail construction and `Value::Path` materialization.
- Every retained memo, group map, and plain output buffer is charged to the workspace budget and ticks cancellation.
- Queries requiring path materialization or per-trail filtering are unaffected and keep exact walker/GPM semantics.
