---
type: adr
area: engine
claim: 8df66610ce38495bd93b34af910c7d8a2f0b8662
date: 2026-12-06
deciders: Relate maintainers
name: 0798-acyclic-chain-count-dp
status: accepted
tags:
  - executor
  - pattern-matching
  - perf
  - concurrency
title: General O(|E|) Parallel Acyclic-Chain Count DP
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0727-morsel-batched-multi-hop-pipeline]]"
  - "[[adr/0739-csr-endpoint-homogeneity-and-degree-count]]"
  - "[[adr/0791-parallel-morsel-driven-execution]]"
  - "[[adr/0796-scoped-thread-safe-token-ledger-and-parallel-morsel-agg]]"
---

# 0798: General O(|E|) Parallel Acyclic-Chain Count DP

## Context

Multi-hop acyclic chain count queries such as LSQB Q1 (5 to 7 directed hops over
distinct relationship types) remain super-linear under row- and path-level
composable operators:

- **(a) Why existing composable operators cannot avoid `O(|paths|)` work.**
  `MorselPipeline` (`Expand` + `Filter` + `SinkMode::Count`, ADR-0727) and
  `BothEndDegreePlan` (`morsel_both_end_count`, ADR-0739) fold the first and
  last hops into `O(1)` degrees, leaving `k - 2` interior hops. Even with both
  endpoints folded, a 5- to 7-hop chain still enumerates `O(|paths_{1..k-1}|)`
  intermediate path tuples across the interior hops. On dense or skewed-tip
  graphs (e.g., a few hub countries or forums fanning out into millions of
  middle-layer posts and comments), path enumeration scales multiplicatively
  with intermediate fanout (`prod_j d_j`) and suffers from Amdahl stragglers
  when a handful of high-degree tip nodes dominate the start frontier.
  Factorized hop-by-hop count propagation computes the exact path count in
  `O(sum_j |E_j|)` edge visits instead of `O(|paths|)`:
  `W_{j+1}[v] = sum_{(u -> v) in E_j} W_j[u]`, yielding a `>= 10x-50x` speedup
  on the entire class of acyclic count chains while eliminating skewed-tip
  stragglers because every hop parallelizes over its full active frontier.

- **(b) Integration without a new top-level executor rung.**
  Rather than introducing a separate top-level pattern rung or predicate
  evaluator, acyclic-chain count DP integrates directly as a factorized count
  mode inside `try_fold_morsel_count` (`exec/morsel_pipeline_count.rs`),
  reusing every existing composable substrate:
  - `ProvenHop` (ADR-0739) to fold clean, label-homogeneous `head` (`hops[0]`)
    and `terminal` (`hops[k - 1]`) hops into `O(1)` degrees;
  - `PreparedNodeFilter` / `NodeBytecode` (ADR-0720) to filter start and
    intermediate frontiers in `BATCH_ROWS` chunks;
  - `AdjReadGuards` + `RelReadGuard` for per-chunk lock-batched snapshot reads;
  - `ParallelBudget` + `parallel::run_chunks_parallel` / `run_stream_parallel`
    (ADR-0791, ADR-0796) for volume-gated parallel work stealing;
  - `WorkspaceCharge::try_retain_with` (ADR-0463, ADR-0555) for upfront memory
    accounting with clean fallback to streaming `morsel_both_end_count` /
    `morsel_count`.

## Decision

Add `exec::chain_dp` (`relate/relate-executor/src/exec/chain_dp.rs`) and invoke
`chain_dp::try_chain_dp_count` inside `try_fold_morsel_count` ahead of
`BothEndDegreePlan` / `morsel_count`:

1. **Canonical Edge-Uniqueness Helper (`hops_pairwise_disjoint`)**:
   - Extract `hops_pairwise_disjoint(hop_types: &[RelTypes]) -> bool` as the
     single canonical pairwise-disjoint relationship-type policy, shared with
     fixed-chain MS-BFS (`frontier/ms_bfs/distinct_fold.rs`).

2. **Exact Soundness Gate (`ChainDpPlan::prove`)**:
   - `chain.hops.len() >= 3` (2-hop chains are already answered in `O(|E|)` by
     `TwoHopDegreePlan` / `try_fold_two_hop_tally`).
   - Acyclic: every hop has `expand_into.is_none()`.
   - No cross-slot filters: `chain.cross_filters.is_empty()`.
   - Automatic edge uniqueness: `match_mode == MatchMode::RepeatableElements`
     or `hops_pairwise_disjoint(&hop_types)`. Overlapping or untyped hops under
     `DIFFERENT RELATIONSHIPS` decline cleanly to `morsel_both_end_count` /
     `morsel_count`; under `REPEATABLE ELEMENTS`, they engage DP (and decline
     back to the general walker if DP declines).
   - Dense span bound: `span = node_id_bound() <= MAX_DP_SPAN` (`1 << 24`,
     ~16M nodes). Upfront `WorkspaceCharge::try_retain_with` charges
     `2 * span * (size_of::<u64>() + size_of::<NodeId>())` (covering both dense
     weight arrays and worst-case dense frontier `Vec<NodeId>` storage). If the
     pool refuses, DP returns `Ok(None)` cleanly and falls back to streaming
     execution with zero leaked bytes.

3. **Synergy with `ProvenHop` Degree Folding**:
   - Independently prove `head` (`hops[0]`) and `terminal` (`hops[k - 1]`) via
     `ProvenHop::prove`. If `head` is proven, seed slot 1 with
     `W[u] = head.degree(u)` (skipping hop 0). If `terminal` is proven, stop DP
     at slot `k - 1` and sum `u128::from(W[v]) * u128::from(terminal.degree(v))`
     (skipping hop `k - 1`). Re-verify `is_still_valid(ctx.graph)` before
     returning; mid-pass invalidation returns `Ok(None)` cleanly.

4. **Zero-`unsafe` Parallel + Serial Hop-by-Hop Execution**:
   - Maintain two dense `Vec<AtomicU64>` weight arrays (`curr_weights` and
     `next_weights`), zeroing `curr_weights` in `O(|curr_nodes|)` as each active
     node is expanded (never an `O(span)` memset between hops).
   - At each hop `j`, price work via `parallel_budget::chain_dp_hop_budget`
     (`|curr_nodes| * avg_hop_degree`) and dispatch through
     `parallel::run_chunks_parallel`.
   - Parallel workers (read-only MVCC snapshot, `not(wasm32)`) acquire
     per-chunk `AdjReadGuards` + `RelReadGuard`, iterate `for_each_hop_at`
     (deduplicating `Direction::Both` via worker-local `UsedSet`), accumulate
     into `next_weights[v]` via `fetch_add(w, Ordering::Relaxed)` (discovering
     each reached node exactly once when `prev == 0`), and detect `u64`
     overflow via an `AtomicBool`.
   - After hop expansion completes, non-trivial target filters run in
     `BATCH_ROWS` chunks via `PreparedNodeFilter` (`NodeBytecode`), zeroing
     `next_weights[v]` for rejected nodes so each reached node is filtered
     exactly once with deterministic `PROFILE` counters.
   - When `ParallelBudget` declines, uncommitted `WriteScratch` writes exist,
     or targeting `wasm32`, execution runs the overlay-aware serial loop over
     `try_for_each_hop_resolved` with `checked_add`.
   - On `u64` weight overflow, DP returns `Ok(None)` cleanly so
     `try_fold_morsel_count` falls back to `u128` streaming counting.

## Consequences

- Acyclic distinct-relationship-type and `REPEATABLE ELEMENTS` count chains of
  length `k >= 3` execute in `O(sum_j |E_j|)` instead of `O(|paths|)`, with
  parallel scaling across every hop frontier and zero `unsafe` code.
- Serial (`RELATE_QUERY_THREADS=1`) and parallel runs produce identical counts
  and deterministic `PROFILE` counters (`node_reads`, `hops`, `neighbor_walks`).
- Memory usage is bounded by `MAX_DP_SPAN` and governed by `WorkspaceCharge`;
  tight pools, large spans, overlapping types under `DIFFERENT RELATIONSHIPS`,
  and `u64` overflows fall back cleanly without failing the query.
