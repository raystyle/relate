---
type: adr
area: engine
claim: 3908077dd1f1ef32fd0581a66c2015f1425c20df
date: 2026-12-05
deciders: Relate maintainers
name: 0791-parallel-morsel-driven-execution
status: accepted
tags:
  - executor
  - pattern-matching
  - perf
  - concurrency
title: Parallel Morsel-Driven Execution across Read-Only MVCC Snapshots
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0753-frontier-multi-source-bit-parallel-bfs]]"
  - "[[adr/0770-zero-row-ms-bfs-popcount-distinct-fold]]"
---

# 0791: Parallel Morsel-Driven Execution across Read-Only MVCC Snapshots

## Context

Relate's in-memory `Graph` is `Send + Sync` at a pinned MVCC snapshot timestamp,
and its physical operators (`MorselPipeline`, `StarDegreePlan`, and zero-row
MS-BFS `PopcountAcc`) already process independent 1,024-node morsels or 64-lane
source chunks into commutative reductions with bounded per-pipeline scratch
memory. However, execution remained single-threaded because `ExecGraph` carries
per-query `!Sync` fields (`WriteScratch`, `Cell` counters, `RefCell` caches,
and lazy `OnceCell` property-store resolution) and `PROFILE` / `WorkspaceCharge`
accounting use thread-local state.

## Decision

Introduce a zero-dependency parallel morsel-driven execution layer built on
`std::thread::scope` and `std::sync::atomic` (no `tokio`, `rayon`, or other
external runtime dependency):

1. **`SharedReadView<'a>` (`Send + Sync`)**:
   - `ExecGraph::shared_read_view()` captures the immutable read-only MVCC
     snapshot (`base`, `pinned_ts`, `CancelToken`, `expression_limit`,
     `MemoLive`, `schema`, `transaction_clock`, and pre-resolved
     `serving_store`) when `has_no_pending_writes()` holds.
   - Queries with uncommitted writes (`WriteScratch`) return `None` and stay
     strictly serial.
   - Each worker thread materializes its own stack-local `ExecGraph<'a>` with
     thread-local `!Sync` counters and caches, keeping hot loops free of atomic
     contention and requiring zero `unsafe` code.

2. **Work-Stealing Morsel Dispatch (`exec::parallel`)**:
   - One canonical `spawn_workers` helper drives `std::thread::scope` workers
     pulling morsels from a lock-free `AtomicUsize` cursor so skewed hub
     distributions rebalance dynamically.
   - Supports `CandidateStream::Ids` (1,024-node chunks),
     `CandidateStream::AllNodes` (`node_scan_partitions(workers * 8)`),
     `CandidateStream::LabelUnion` (per-label 1,024-node chunks with read-only
     prior-label deduplication), and 64-lane MS-BFS source chunks.
   - Small inputs below `MIN_PARALLEL_WORK` (4,096 nodes) stay single-threaded
     to avoid thread-spawn overhead on point and small-graph queries.

3. **Memory, Cancellation, Panic, and `PROFILE` Parity**:
   - **Memory (`WorkspaceCharge`)**: Because `WorkspaceCharge` reads the
     coordinator thread's active `TokenLedger`, the coordinator reserves
     `workers * per_worker_bytes` upfront via `try_retain` and gracefully halves
     `workers` down to `1` (serial fallback) under tight pools instead of
     failing spuriously. Per-worker `expression_budget` deltas fold back into
     the coordinator after join.
   - **Cancellation & Panics**: Workers poll the shared `CancelToken` and a
     shared `AtomicBool` abort flag set on the first worker error or panic
     (`AbortOnDrop`), and worker panics propagate via
     `std::panic::resume_unwind`.
   - **`PROFILE` Counters**: Workers inherit armed `PHASE_PROFILING` /
     `STORE_PROFILING` flags via a `Drop`-safe guard, capture per-worker
     counter deltas (`node_reads`, `hops`, `neighbor_walks`, `expand_into`,
     `zone_skips`, `memo`, `frontier`, `seek_ns`, `walk_ns`), and fold them
     into the coordinator's thread-local counters after join.

4. **Configuration & Platform Gating**:
   - `RELATE_QUERY_THREADS` configures the worker cap (`0` or unset defaults to
     `available_parallelism()`, capped at `64`; `1` forces serial execution).
   - On `wasm32`, parallel dispatch compiles out cleanly behind
     `#[cfg(not(target_arch = "wasm32"))]` and executes serially.

5. **Initial Parallel Consumers**:
   - `morsel_pipeline::morsel_count` (chain, cycle `ExpandInto`, and
     terminal-hop degree counts).
   - `morsel_pipeline::morsel_both_end_count` (both-end degree-folded chains).
   - `degree_count::star::StarDegreePlan::run` (star and optional-star counts).
   - `frontier::ms_bfs::distinct_fold` (`PopcountAcc` 64-lane distinct folds).

## Consequences

- Multi-core speedup on large scan, expand-count, star-count, and MS-BFS
  distinct-fold queries with zero new crate dependencies and zero `unsafe`.
- Serial (`RELATE_QUERY_THREADS=1`) and parallel runs produce identical query
  results and deterministic `PROFILE` read/hop/expand/frontier counters.
- Dynamic hash-table aggregations (`MorselAgg` grouped sinks) and
  materialized-row pipelines remain serial until a thread-safe sub-ledger for
  dynamic per-worker growth lands in a follow-up change.

## Later references

- [[adr/0796-scoped-thread-safe-token-ledger-and-parallel-morsel-agg]] —
  makes `TokenLedger` thread-safe and closure-scoped across `std::thread::scope`
  workers, replaces upfront speculative `try_retain` worker probing with
  side-effect-free `available_headroom()` sizing plus live per-worker
  `WorkspaceCharge` reservations, and parallelizes grouped and ungrouped
  `MorselAgg`.
- [[adr/0798-acyclic-chain-count-dp]] — adds `O(|E|)` parallel hop-by-hop
  count DP inside `try_fold_morsel_count` for acyclic fixed-length chains
  (`k >= 3`) using `run_chunks_parallel` and `ParallelBudget`.
