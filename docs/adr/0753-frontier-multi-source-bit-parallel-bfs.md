---
type: adr
area: engine
claim: cd23c48f67c8768fa2775fd2365e18338838b346
date: 2026-12-02
deciders: Relate maintainers
name: 0753-frontier-multi-source-bit-parallel-bfs
status: accepted
tags:
  - executor
  - pattern-matching
  - perf
title: Multi-Source Bit-Parallel BFS for Flat FrontierNfa Traversals
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0478-frontier-nfa-qpp-kernel]]"
  - "[[adr/0521-sparse-frontier-tables]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0612-batch-the-shortest-fan-with-a-multi-source-sweep]]"
---

# 0753: Multi-Source Bit-Parallel BFS for Flat FrontierNfa Traversals

## Context

`FrontierNfa` ([ADR-0478](./0478-frontier-nfa-qpp-kernel.md)) eliminates
exponential trail enumeration on quantified path patterns by running a
level-synchronous BFS per seed node. When a query evaluates reachability from
many sources — such as multi-source distinct-endpoint queries
(`MATCH (s:S)-[:R*1..k]->(t:T) RETURN DISTINCT s.id, t.id` or
`count(DISTINCT t)`) or correlated existence filters
(`MATCH (s:S) WHERE EXISTS { (s)-[:R*1..k]->(:T) } RETURN count(s)`) — per-seed
BFS still scans shared intermediate subgraphs once per source. On a 200-source
shared DAG or attack-path graph, every shared relay node's adjacency list is
read up to 200 times.

Additionally, `kernels::try_exists_kernel` previously rejected non-empty
entering rows before dispatching to `frontier_run::try_frontier_exists`,
preventing correlated `EXISTS` subqueries from engaging `FrontierNfa` even for
a single row.

## Decision

1. **64-lane Multi-Source Bit-Parallel BFS (`ms_bfs`) inside `exec/frontier`.**
   - Pack up to `LANES = 64` distinct source seeds into one `u64` bitmask word
     per node slot (`visited`, `frontier`, `next`) with sparse active-node
     lists (`frontier_nodes`, `next_nodes`) and an O(touched) `touched` reset
     list between chunks.
   - Eligibility (`ms_bfs::eligible`):
     - Flat 1-state self-loop `FrontierNfa` (`states == 1`, `start == 0`,
       `transitions.len() == 1`, `epsilons.is_empty()`, no per-state guards, no
       transition predicates).
     - `min_hops <= 1`: guarantees exact trail semantics on first arrival for
       every non-seed node without invoking the re-arrival search (`min_hops == 0`
       admits depth-0 seeds directly; `min_hops == 1` handles directed and
       walk-pool self-arrivals via a `reached_self` mask and undirected
       trail-pool self-cycles via an exact half-depth branch-labeled cycle
       check).
     - Store `node_id_bound() <= MAX_SPAN` (`1 << 23`). Larger spans and higher
       `min_hops` or multi-state NFAs decline cleanly to per-seed `frontier::run`
       ([ADR-0521](./0521-sparse-frontier-tables.md)).
   - All dense workspace tables are charged upfront via
     `WorkspaceCharge::retain_with` ([ADR-0463](./0463-expression-allocation-budget.md))
     and reused across 64-lane chunks. Graph reads use
     `ExecGraph::try_for_each_hop_resolved` for full uncommitted write-overlay
     visibility, sample `cancel_tick()` per level, and enforce
     `FRONTIER_WALK_BUDGET` with `edge_visits` counted once per active-node
     adjacency scan (amortized across up to 64 lanes).

2. **Two entry points sharing the core 64-lane sweep.**
   - **Multi-source `DistinctEndpoints` (`run_endpoints_batch`)**: wired into
     `frontier_run::for_each_admitted_endpoint_until` whenever `ms_bfs::eligible`
     holds and a clause yields `>= 2` seeds (single or multiple entering rows),
     streaming bounded 64-seed chunks ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)),
     deduplicating duplicate seeds per chunk, preserving `Memoized` target
     admission, `BoundaryPair::admits`, `PROFILE` counters, and
     `ControlFlow::Break` early exit.
   - **Correlated `EXISTS` (`exists_batch`)**:
     - Unblock single-row correlated `EXISTS` by moving `try_frontier_exists`
       above the empty-row guard in `kernels::try_exists_kernel`.
     - Wire batched 64-lane `EXISTS` / `NOT EXISTS` evaluation in
       `exec/match_clause.rs` for top-level `AND` conjuncts whose subquery
       compiles via `compile_frontier(..., Consumer::Exists, ...)` and passes
       `ms_bfs::eligible`. Hit lanes retire immediately (`active &= !hit_mask`),
       halting each chunk as soon as `active == 0`. Non-conjunctive (`OR`),
       mutating, unbound, or non-node cases decline cleanly to per-row
       evaluation.

## Consequences

- Multi-source `DistinctEndpoints` and correlated `EXISTS` over shared graphs
  reduce store neighbor walks by an order of magnitude (12x–25x on 200-source
  shared DAGs, approaching 64x on denser shared subgraphs) while maintaining
  exact parity with per-seed `FrontierNfa` BFS and uncommitted write overlays.
- No new executor fast-path rung is introduced: `ms_bfs` operates strictly
  inside the existing `FrontierNfa` rung and declines transparently to per-seed
  `frontier::run` outside its flat 1-state `min_hops <= 1` envelope.

## Later references

[ADR-0809](./0809-exists-verdicts-are-pair-level.md): the `Exists` consumer's admission widened to
pair-level conjuncts, so the batched arm this decision wires no longer
serves every subquery that compiles — a sub-body carrying a pair-level
conjunct declines the batch here and keeps the per-row evaluation, whose
arrival check consults the conjunct per (seed, endpoint) pair.
