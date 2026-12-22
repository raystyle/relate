---
type: adr
area: engine
claim: ec0c7cdfd01f0f4598482ebaa51441a8ac6565c1
date: 2026-12-10
deciders: Relate maintainers
name: 0879-parallel-vector-scan
status: accepted
tags:
  - executor
  - index
  - perf
  - search
title: Parallelize vector scans over the canonical morsel pool
REFERENCES:
  - "[[adr/0018-concurrent-snapshot-reads]]"
  - "[[adr/0111-engine-bounded-execution]]"
  - "[[adr/0256-vector-search-flat-scan-rewrite]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0678-search-complex-patterns-and-entity-constrained-window]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0791-parallel-morsel-driven-execution]]"
  - "[[adr/0801-vector-companion-overfetch-default]]"
  - "[[adr/0832-parallel-fulltext-corpus-build]]"
  - "[[adr/0842-vector-scan-f32-accumulation]]"
  - "[[adr/0871-profile-peak-working-set-per-operator-and-statement]]"
---

# 0879: Parallelize vector scans over the canonical morsel pool

## Context

A vector index answers a similarity search through one of two paths
([ADR-0256](./0256-vector-search-flat-scan-rewrite.md)):

- the **exact scan** — every live carrier in the index population is
  scored and a `limit`-sized top-k window is filled. On a node index it
  enumerated the population once and then, per id, read one single-key
  property ([ADR-0706](./0706-vector-packed-coordinates.md) decision 3),
  parsed its coordinates, computed the similarity, and admitted the
  candidate to the window. On a store with `n` nodes of dimension `d` the
  scan costs `n × d` coordinate operations plus `n` interner-backed reads
  — at 1M nodes and `d = 768`, ~768M operations and 1M reads, the largest
  single-core cost in any vector query.
- the **binary companion** ([ADR-0424](./0424-vector-binary-companion.md),
  [ADR-0801](./0801-vector-companion-overfetch-default.md)) — a BINARY
  index codes every carrier; stage 1 estimates every coded row's score by
  AND-and-popcount, keeps the best `expansion × limit` by estimate, and
  stage 2 reranks that window (and every uncodable carrier) with the exact
  kernel. The estimates are order-independent per row; the rerank is
  order-independent per survivor. Both stages were single-threaded.

Both paths fold a bounded top-k over independent per-candidate work, so
neither answer depends on visit order: the fold is a window over a total
order — `ranked_better_cmp`, `f64::total_cmp` on the score plus element id
ascending on a tie.

The engine already has one parallel driver for exactly this shape —
`run_chunks_parallel` ([ADR-0791](./0791-parallel-morsel-driven-execution.md)):
ids sliced into budget-decided morsels, lock-free work stealing, per-worker
`ExecGraph` over the statement's `SharedReadView`, a bounded accumulator per
worker and a merge fold, with pending-write, nested-worker, headroom,
`wasm32` and cancellation policy in one place. `spawn_workers` installs the
coordinator's token ledger on every worker (`with_worker_ledger`), so
`WorkspaceCharge` admission, the cancel token and the
[ADR-0871](./0871-profile-peak-working-set-per-operator-and-statement.md)
per-operator peak working set apply to worker state without new plumbing.
The vector companion's cold build
([ADR-0424](./0424-vector-binary-companion.md)) and the fulltext corpus
build ([ADR-0832](./0832-parallel-fulltext-corpus-build.md)) already run
on it. Neither vector scan path did.

## Decision

**Delivery is two pull requests under this one decision.** The first
parallelizes the exact node-index scan (`value_window` in `exec/vector.rs`,
the pool drive and the shared per-candidate body in
`exec/vector/exact_pool.rs`) and nothing else. The second
parallelizes the companion (`companion_window`'s stage 1 estimate sweep
and stage 2 rerank in `exec/vector.rs`, `exec/vector/rerank.rs`), leaving
the companion's cached build and per-index state untouched — the pool is
applied to the *scan*, never to the build or the cache.

1. **The exact node-index scan runs on the canonical pool.** `value_window`
   enumerates `node_population_ids` once and hands the ids to
   `exact_pool::node_window`, which drives the pool through
   `run_chunks_parallel` and the shared `ChunkSource<i64>`. Each worker fills
   its own `limit`-sized `TopWindow` (`TopWindow::vector_window`) from the
   morsels it pulls; each worker returns its sorted window, and the
   coordinator's merge pushes every survivor into one `TopWindow`. The
   per-candidate fold — the single-key read, `value_coords` scoring and the
   lazy `node_filters_pass` gate — is one call into the existing
   `rerank::exact_fold` that the workers and the serial fallback both make;
   the module owns both modes, so the caller never sees a nullable mode.

2. **The companion's two stages run on the same pool.** Stage 1 is a
   chunked estimate sweep: each worker keeps its own bounded
   `expansion × limit` window of `(estimate, id)` under the same total
   order, and the coordinator merges the windows into the one overfetch
   window. Stage 2 reranks the merged survivors (and every uncodable
   carrier the companion already collects) in morsels, each worker
   producing exact `(score, id)` pairs that the coordinator folds into the
   final `limit` window. The approximate-ids/exact-scores contract of
   [ADR-0801](./0801-vector-companion-overfetch-default.md) is unchanged:
   the parallel companion answers exactly what the serial companion
   answers, not what the exact scan answers.

3. **Relationship indexes stay serial.** Their population arrives as
   already-read `(id, properties)` records, not as an id slice; there is no
   id-shaped morsel source to cut. The relationship arm keeps its sweep.

4. **One volume gate per scan, derived from its own work.** The gate is
   part of the contract: a scan parallelizes only when its estimated work
   clears `MIN_PARALLEL_WORK_UNITS` (50,000), so a handful of comparisons
   never pays the pool's coordination, and a small query's latency and
   memory charge are unchanged. `vector_scan_budget` prices one work unit
   per coordinate multiplied plus a fixed per-candidate
   read/parse/admission cost — `n_ids × (dim + 8)` — so the estimate takes
   both the row count and the dimension into account, because the work per
   row scales with `dim`. The companion's stage 1 and stage 2 use the same
   dimension-aware estimator when their pull request lands (stage 1 over
   the coded rows, stage 2 over the merged survivors plus the uncodable
   carriers). Chunks span 64 to `BATCH_ROWS`; the pool then applies
   `ParallelBudget::decide` against `resolve_query_threads()` — the
   `RELATE_QUERY_THREADS` knob — so the existing worker scaling and morsel
   sizing are reused, not re-derived. `stream_estimated_len` is not
   reused: the scans' population is a materialized id slice whose length is
   already exact.

5. **The answer is identical to the serial path.** The global top-`k`
   under the total order `(score desc, id asc)` contains at most `k − 1`
   better candidates inside any worker's morsel share, so every global
   survivor fits that worker's `k`-sized window; merging the workers'
   windows under the same comparator yields the serial scan's exact ids,
   exact `f32`/`f64` score bits
   ([ADR-0842](./0842-vector-scan-f32-accumulation.md) unchanged), and
   exact tie order — for the exact scan and, with `k = expansion × limit`
   on stage 1 and `k = limit` on stage 2, for the companion. The companion
   keeps its uncodable-carrier pass: a carrier stage 1 cannot code is
   scored exactly outside the estimate window, and that set is folded into
   stage 2 in both modes.

6. **Decline is a fallthrough, not a second implementation.** When the
   pool returns `None` — one configured thread, pending writes, a nested
   worker, tight headroom, `wasm32`, or work below the threshold — the same
   fold body runs over the whole enumerated id slice in one window (exact
   scan), or the same two stages over the same population (companion). There
   is one scoring path, one per-candidate step and one filter gate per scan;
   the two modes differ only in how the ids are partitioned.

7. **Worker state is charged through the worker ledger.** The pool's
   `spawn_workers` already installs the coordinator ledger on each worker
   (`with_worker_ledger`) and folds each worker's PROFILE delta, so the
   cancel token, `WorkspaceCharge` and the per-operator peak working set
   ([ADR-0871](./0871-profile-peak-working-set-per-operator-and-statement.md))
   need no new machinery. Each worker retains only its own bounded window
   (`limit`, or `expansion × limit` on stage 1), charged through a
   `WorkspaceCharge` the way the grouped 0-hop fold charges its partial
   table ([ADR-0463](./0463-expression-allocation-budget.md),
   [ADR-0555](./0555-operators-stream-rows-never-accumulate.md)); the
   pool's `reserve_workers` headroom check uses the same per-worker byte
   estimate.

8. **The search filter gate stays the per-row read.** The search filters
   (`PreparedSearchFilter`: comparisons, exists, in-set, entity-set) are a
   separate prepared vocabulary from the IR `NodeBytecode`
   ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)) and are
   kind-aware (node vs relationship). Reusing the zero-hop bytecode
   prefilter would mean translating that vocabulary into a second predicate
   compiler, which the code-shape rules forbid; the scan keeps
   `node_filters_pass`, reading a row's other properties only when the
   window that would keep it is evaluated in that worker
   ([ADR-0678](./0678-search-complex-patterns-and-entity-constrained-window.md)).
   A parallel run may therefore read the filter of a row the global window
   later drops — a wasted read, never a different answer.

9. **Cancellation and the thread knob are the pool's.** The pool polls
   the statement's cancel token at every morsel claim, and both modes charge
   the same `rerank::charge_cancel_ticks` window per row chunk
   ([ADR-0111](./0111-engine-bounded-execution.md)); the relationship sweep
   charges that same window. Neither mode returns a partial answer. The
   worker count is the process-wide query-thread resolution (`0`/unset =
   available parallelism, `1` = serial), the same knob every parallel
   operator reads.

10. **No new executor rung, operator, or predicate compiler.** Both
    changes sit inside existing scan arms: (a) no composable physical
    operator expresses a similarity top-k over an index population —
    `Scan` yields rows by label, not by a coordinate property with a
    per-row computed score; (b) no rung is added or retired — the arms
    already exist and are only parallelized; (c) the arms keep consuming
    the general evaluator (`value_coords`, `node_filters_pass`), no new
    predicate subset; (d) the integration tests pin the wired and candidate
    shapes — literal, `$param` and filtered perturbations, `PROFILE`
    vector counters included — on the same `VectorScan` plan and on the
    exact/companion path rather than a silent decline.

## Alternatives considered

- **Pair the scans with a SIMD kernel instead.** The bulk `f32` scan
  ([ADR-0842](./0842-vector-scan-f32-accumulation.md)) already covers
  `x86_64`/`aarch64` and composes with parallelism; the value scan is the
  portable path every other target takes, and the remaining exact-scan
  cost is the per-candidate property read, not the vector arithmetic.
  Parallelism applies to both, so this is not either/or; a kernel is a
  separate concern.
- **A new vector-specific worker pool.** Rejected: `run_chunks_parallel`
  already owns threads, chunking, budget, cancellation, panic propagation,
  memory admission and the worker ledger; a second pool would duplicate
  all seven policies.
- **Parallelize the companion's cached build too.** Rejected: the build is
  already parallel ([ADR-0424](./0424-vector-binary-companion.md)), and
  its cache and per-index state are read-only inputs to the scan. This ADR
  changes only the scan.
- **A bytecode prefilter for the search filters.** Rejected: it is a
  second compiler for a separate filter vocabulary (see Decision 8), and
  the filter read is already lazy — only window survivors read properties.
- **Parallelize the relationship arm too.** Its population is a record
  sweep, not an id slice; adapting it means a second morsel source over
  already-materialized records. Left serial until a measurement shows the
  relationship sweep is hot.
- **Per-worker full-population scratch, merged at the end.** Rejected: it
  makes retained memory scale with the population
  ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)); the
  per-worker window is bounded by the query's own `LIMIT` (and, on
  companion stage 1, by the overfetch width).
- **Persist an approximate index.** Out of scope — the exact scan is the
  correctness floor behind the companion
  ([ADR-0424](./0424-vector-binary-companion.md),
  [ADR-0801](./0801-vector-companion-overfetch-default.md)); this ADR
  keeps each path's answer and makes it faster.

## Consequences

- The exact vector scan scales with configured threads on large node
  populations; small populations and single-thread configurations are
  byte-identical to the serial scan, spawn no workers, charge no window,
  and pay no coordination overhead — pinned by a test that a small
  population leaves the engagement counter at zero while a large one moves
  it. The companion's two stages gain the same gate and treatment when its
  pull request lands.
- Results are identical to the serial path each replaces — ids, score
  bits, tie order — pinned by a serial-vs-parallel differential test per
  path. The exact scan's differential test covers query seeds, limits
  (including one larger than the population), dense score ties, and the
  filtered and unfiltered gates. The companion's covers stage 1, the exact
  rerank, the uncodable-carrier handling and the filter gate.
- Each worker retains at most one bounded window (`limit`, or the
  overfetch width on stage 1), so peak memory stays bounded by the query's
  `LIMIT`, not by the population; the charge is admitted through the
  pool's per-worker reservation and reported in `PROFILE`
  ([ADR-0871](./0871-profile-peak-working-set-per-operator-and-statement.md)).
- `PROFILE`'s vector-scan counters are unchanged: the coordinator notes one
  `value_scan` or `companion` per scanned clause, and the pool's
  per-worker counter deltas fold as every other operator's do
  ([ADR-0791](./0791-parallel-morsel-driven-execution.md)).
- Cancellation semantics are unchanged in either mode; a cancelled
  statement abandons the scan and returns the cancellation error.
- The speedup is bounded by memory bandwidth on the property read path; on
  `NONE`-quantized indexes with wide vectors the arithmetic and the read
  contend, so the speedup is measured, not assumed.
