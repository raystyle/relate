---
type: adr
area: engine
claim: 8a9c869c257443fc0453bb905a9725bfec077358
date: 2026-12-11
deciders: Relate maintainers
name: 0897-parallel-and-batched-hybrid-combine
status: accepted
tags:
  - executor
  - observability
  - perf
  - search
title: Parallel and batched hybrid COMBINE — row morsels and a source fork over the canonical pool
REFERENCES:
  - "[[adr/0379-hybrid-search-combine]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0791-parallel-morsel-driven-execution]]"
  - "[[adr/0879-parallel-vector-scan]]"
  - "[[adr/0892-filter-first-vector-search]]"
  - "[[adr/0893-filter-first-binary-companion]]"
  - "[[adr/0894-filter-first-plan-visibility]]"
---

# 0897: Parallel and batched hybrid COMBINE — row morsels and a source fork over the canonical pool

## Context

[ADR-0379](./0379-hybrid-search-combine.md)'s hybrid-search `COMBINE`
evaluates, per incoming row of the driving table, every weighted
source's ranked candidate list and fuses them by weighted reciprocal
rank fusion (WRRF). Both loops are serial: `search_match_clause` walks
the input rows one at a time, and `combine_candidates` fetches a row's
sources one at a time. A vector source's own scan already parallelizes
internally ([ADR-0879](./0879-parallel-vector-scan.md),
[ADR-0892](./0892-filter-first-vector-search.md),
[ADR-0893](./0893-filter-first-binary-companion.md)), but that leaves
two gaps: a COMBINE over many driving rows fuses row after row on one
core, and a single-row COMBINE fetches its independent sources one
after another. The canonical morsel pool
([ADR-0791](./0791-parallel-morsel-driven-execution.md)) already owns
the policies this needs: `run_chunks_parallel` with
`ParallelBudget::decide`, the nested-worker guard that declines a
fan-out requested from inside a worker, the worker ledger,
cancellation, and the serial fallthrough on decline.

## Decision

Parallelize `COMBINE` on the canonical pool in two shapes over one
body. Delivery is sliced: (1) charge the fused map, (2) row morsels,
(3) the source fork, (4) observability, (5) benchmarks, (6) fulltext
scan parallelism only if the benchmarks call for it.

1. **Row-morsel shape (multi-row input).** `search_match_clause` hands
   the input-row slice to `run_chunks_parallel`; each worker runs the
   existing per-row body — source fetches, fusion, the post-WHERE
   filter, the OPTIONAL null row — unchanged, over its morsel of rows
   (at most `BATCH_ROWS`). Outputs are index-tagged and merged in
   input-row order, so the clause's output order is the serial order.
2. **Source-fork shape (single-row input).** `combine_candidates`
   forks the source fetches as pool items, one chunk per source (the
   union-arms budget precedent); the coordinator fuses the returned
   ranked lists in source order with the existing fusion loop.
3. **Fan-outs never stack.** The nested-worker guard makes a row
   worker's inner vector scan decline to serial, and a source-fork
   worker's scan likewise: a query gets row parallelism or source
   parallelism or an inner scan's parallelism, never a product.
4. **Decline is a fallthrough, not a second implementation.** When the
   pool declines (one thread, pending writes, a nested worker, tight
   headroom, `wasm32`, work below the threshold) the identical serial
   body runs: one fusion body, one per-row body; the mode is the
   pool's decision.
5. **Bit-determinism.** Fusion is per-row, accumulates each source's
   contributions in fixed source order and fixed rank order with a
   fixed `f64` add order, and windows under the one total order (fused
   score descending, entity id ascending). Parallel and serial answers
   are byte-identical — ids, fused score bits, tie order — pinned by
   differential tests per shape.
6. **Batched means input-row morsels, not re-scoring.** WRRF consumes
   ranks only; each row is fused independently and no re-score step
   exists (adding one would change the scores). The per-row fused map
   is a declared bounded accumulator — bounded by the sum of the
   sources' fetch depths — charged through `WorkspaceCharge`
   ([ADR-0463](./0463-expression-allocation-budget.md),
   [ADR-0555](./0555-operators-stream-rows-never-accumulate.md)); that
   charge is the first slice, ahead of any parallelism.
7. **Volume gates per shape.** Each shape prices its own work units
   for `ParallelBudget::decide` (row morsels: rows times sources times
   fetch depth; the fork: sources times fetch depth), so a small
   COMBINE never pays coordination.
8. **Fulltext scans stay serial inside the fusion.** Parallelizing a
   fulltext source's posting scan is feasible (the within-document
   clause-fold order is per-document deterministic) but deferred until
   a benchmark shows fulltext dominates a COMBINE, then lands under
   its own ADR.
9. **Observability.** EXPLAIN carries the per-source filter-first
   eligibility marker inside a COMBINE: each vector source the one
   eligibility predicate of [ADR-0894](./0894-filter-first-plan-visibility.md)
   accepts reads `VECTOR INDEX <name> (filter-first: eligible)` in the
   COMBINE's details text, nested sources included; a fulltext source never
   carries one (the parser rejects its property filter). PROFILE gains one
   record per source and the fused stage's figures, on one key scheme every
   surface shares: `CombineFusedEntries` and `CombineFusedBytes` (the fused
   set's size and the bytes its maps charged to the workspace, summed over
   input rows) and a `CombineSources` list of maps, one per source in
   first-seen order. An entry carries `Source` (the 0-based ordinal path,
   dot-joined, so a nested COMBINE's sources read `1.0`, `1.1`), `Kind`
   (`vector`, `fulltext`, `combine`), `Index` (absent on a nested combine),
   `Candidates` (the fetched list's length, summed over input rows), and the
   scan group of its kind spelled with the node-level keys — the
   `VectorScan*` serving-path group on a vector source (value scan,
   companion, filter-first), the new `FulltextScan*` group on a fulltext one
   (postings read, documents scored, corpus warm, corpus built), neither on
   a nested combine, whose inner sources carry the scans so none counts
   twice. The fulltext group is also emitted at node level for a plain
   fulltext `SEARCH`; it is the production form of the test-only scored-
   documents pin. The records are counted on the coordinator after any pool
   join, accumulate only while a PROFILE arm is armed (one flag read per
   source fetch otherwise), allocate once per source fetch and never per
   candidate, and change no row, order, score or error. The `relate.plan/v1`
   document spells the same facts as `actual.fulltext_scan` and
   `actual.combine`.
10. **One diagnostic switch.** `RELATE_COMBINE_PARALLEL`, on by
    default, reads the shared off-spelling vocabulary (`off`, `0`,
    `false`, `no`, case-insensitive; unset, empty and unrecognized
    keep the default) of `RELATE_VECTOR_COMPANION` and
    `RELATE_VECTOR_FILTER_FIRST`; read per search, never Cypher
    syntax; in-process A/B uses the `test-hooks` deny-list, never the
    process-global variable.
11. **No new executor rung, operator, or predicate compiler.** (a) No
    composable physical operator expresses per-row rank fusion over
    index sources — [ADR-0379](./0379-hybrid-search-combine.md)
    already rejected the statement-level rewrite; (b) no rung is added
    or retired — the existing serial bodies are only re-driven; (c)
    the scans keep consuming the general evaluator and the prepared
    search filters, no new predicate subset; (d) differential and
    plan-shape tests pin the syntactic perturbations (literal vs
    `$param` WEIGHT/CONSTANT/LIMIT, nested COMBINE, reversed source
    order) on the same plan and the same answers.

## Alternatives considered

- **Pipelined streams between sources and fusion.** Rejected: a source's rank-`i` contribution exists only once its full ranked list is windowed, so streaming adds no overlap the source fork does not already give.
- **Kind-split fan-out (vector on the coordinator, fulltext on workers).** Rejected: a bespoke rung keyed on source kind; the source fork is kind-blind and subsumes it.
- **New syntax exposing per-source scores.** Rejected: a dialect change needing its own proposal; per-source attribution ships through PROFILE instead.
- **Requiring a LIMIT on COMBINE.** Rejected: the unbounded fused window stays legal; the fused map is charged instead ([ADR-0463](./0463-expression-allocation-budget.md)).
- **Changing the fused tie-break** (entity id ascending). Left as is: a user-visible result change with no correctness motive.
- **Enabling widening/growth for a fused list under correlated (pattern-reading) sources.** Left as is: a fused list is a fixed window (`may_widen` stays `false`).
- **Softening per-source error tolerance** (a failing source contributes nothing). Left as is: a source error fails the statement.
- **Sort/merge-join fusion over rank arrays.** Deferred: a perf-only option once the fused map is charged and measured; no semantics change.

## Consequences

- A multi-row COMBINE scales with the configured query threads; a single-row COMBINE overlaps its source fetches; small inputs stay byte-identical to the serial path and pay no coordination.
- Results are identical to the serial path — ids, fused score bits, tie order — pinned by serial-vs-parallel differential tests per shape, including the nested-COMBINE and correlated-source forms.
- The fused map is charged through `WorkspaceCharge`; per-worker state stays bounded by the sources' fetch depths and the fused window.
- EXPLAIN and PROFILE gain the per-source facts named in point 9; every surface that renders plan details or the plan document carries them in the same change.
- `RELATE_COMBINE_PARALLEL` switches the parallel shapes off without a downgrade; the serial body is the same code.
- Open risks the slices must close: the fulltext corpus memo is `RefCell`-backed and not `Sync`, so row-parallel workers cannot share the clause's `SearchEnv` as-is — the row-morsel slice lands a per-worker memo (or a synchronized one) first; the deferred (pattern-reading) per-row path reaches the fusion through the same `search_spec_candidates` body and is covered by the same worker body; `run_chunks_parallel`'s `T: Sync` item bound must hold for rows.

## Later references

[ADR-0930](./0930-fulltext-profile-corpus-outcomes-and-build-time.md) amends point 9 in the fulltext
scan group only: `corpus_built` stays in the plan document as the derived sum of
the new `corpus_cold`, `corpus_rebuilt` and `corpus_statement_built`, and the group gains `corpus_documents` and three build
phase times. The rest of point 9 stands.

[ADR-0953](./0953-hybrid-combine-per-source-score-aliases.md) revisits the rejected "new syntax exposing per-source scores": a COMBINE source may carry `SCORE AS`, and per-row source scores ship as result columns. `PROFILE` attribution (point 9) is unchanged.
