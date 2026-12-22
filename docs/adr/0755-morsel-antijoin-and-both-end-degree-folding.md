---
type: adr
area: engine
claim: a7c39ff433285c5fcd1be75c0f16425fe2c985e8
date: 2026-12-02
deciders: Relate maintainers
name: 0755-morsel-antijoin-and-both-end-degree-folding
status: accepted
tags:
  - executor
  - memory
  - observability
  - pattern-matching
  - perf
title: Morsel-Batch Cross-Slot Anti-Join and Both-End Degree-Count Folding in MorselPipeline
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0473-contracted-traversal-kernels]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0727-morsel-batched-multi-hop-pipeline]]"
  - "[[adr/0739-csr-endpoint-homogeneity-and-degree-count]]"
  - "[[adr/0749-wcoj-multi-way-csr-intersect]]"
---

# 0755: Morsel-Batch Cross-Slot Anti-Join and Both-End Degree-Count Folding in MorselPipeline

## Context

Multi-hop fixed-length `MATCH ... RETURN count(*)` queries fall back to the
per-row `Walker` in two high-impact cases:

1. **Legacy stage-width ceiling on 5–6 hop counts.** `try_fold_morsel_count`
   carried a legacy `chain_stages_fit` check (`MAX_ESTIMATED_STAGE_ROWS = 2^20`)
   inherited from the retired materializing `chain_count` kernel. Because
   `MorselPipeline` ([ADR-0727](./0727-morsel-batched-multi-hop-pipeline.md))
   streams fixed `BATCH_ROWS = 1024` morsels and never materializes intermediate
   stage vectors, high-cardinality 5–6 hop chains were needlessly declined to
   `Walker`, losing both morsel batching and `O(1)` terminal-hop degree folding
   ([ADR-0739](./0739-csr-endpoint-homogeneity-and-degree-count.md)).
2. **Cross-slot `WHERE` predicates.** `matcher::compile_chain` required every
   `WHERE` conjunct to reference a single node variable. Two-variable node
   comparisons (`a <> c`, `a = c`) and 1-hop edge-existence predicates
   (`[NOT] (a)-[:T]-(c)`, `[NOT] EXISTS { (a)-[:T]-(c) }`) declined the chain
   entirely, forcing `Walker` to evaluate anti-joins per complete `Row` after
   expanding downstream hops instead of filtering early in the morsel pipeline.

## Decision

Extend the existing composable `MorselPipeline` and `degree_count` primitives —
adding **zero** new bespoke executor rungs:

1. **Unblock streaming `morsel_count` on high-cardinality chains.** Remove the
   obsolete `chain_stages_fit` gate from `try_fold_morsel_count` while retaining
   it in `kernels::engages` for `KernelMode::Rows` (which returns a materialized
   `Vec<Row>`). Peak memory in `morsel_count` remains `O(k * BATCH_ROWS)` and is
   charged via `WorkspaceCharge` ([ADR-0463](./0463-expression-allocation-budget.md),
   [ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).
2. **Typed `CrossSlotFilter` inside `Chain` and `MorselPipeline`.** Partition
   `WHERE` conjuncts in `compile_chain`: single-variable predicates continue to
   compile into `NodeBytecode` ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md))
   unchanged; `a <> b` / `a = b` (including `NOT` wrappers) and 1-hop plain
   `[NOT] (a)-[:T]-(b)` / `[NOT] EXISTS { (a)-[:T]-(b) }` (anonymous
   relationship) over bound chain node slots compile into
   `CrossSlotFilter::{NodeSlotCmp, EdgeExists}`. Any other conjunct declines
   cleanly to `Walker`.
   - Each filter attaches to the earliest stage where both slots are bound
     (`max_slot == 0` at start, `max_slot == j + 1` at hop `j`), with
     `NodeSlotCmp` sorted ahead of `EdgeExists` so integer comparisons clear
     `SelectionMask` bits before any adjacency lookup.
   - `EdgeExists` reuses the bounded, MVCC-aware `CsrCache` and `peer_run` from
     [ADR-0749](./0749-wcoj-multi-way-csr-intersect.md) (lazily allocated only
     when an `EdgeExists` filter is present), checks static endpoint labels
     first, early-outs on degree 0 when `!graph.has_write_overlay()`, and probes
     the smaller-degree endpoint in `O(log deg)`.
   - `try_fold_two_hop_tally`, `TwoHopDegreePlan::prove`, and the 1-hop arm of
     `try_run_morsel_agg_degree_count` decline when `cross_filters` is
     non-empty; `TerminalHopCount::prove` declines only when a filter touches
     the terminal slot (`max_slot >= k`), allowing prefix anti-joins to compose
     with `O(1)` terminal-hop degree folding.
3. **Both-end degree folding (`BothEndDegreePlan`) & disjoint-type fast path.**
   - Precompute `has_any_overlap` in `TerminalHopCount` to return `proven.degree`
     directly in `O(1)` when no prefix hop shares a type with the terminal hop.
   - For `k >= 3` chains whose head hop (`hops[0]`) is unfiltered (`is_labels_only`
     on `start`), non-`expand_into`, unreferenced by any later `expand_into` or
     `cross_filter`, and type-disjoint from `hops[1..]`, fold `hops[0]` into a
     per-row `u64` multiplicity weight on slot 1 (skipping weight 0) and traverse
     only the `k - 2` middle hops, summing `weight * terminal.completions(...)`.
   - Extend `windowed_homogeneity_proof` and `ProvenHop::prove` to admit
     `Direction::Both` when the hop's types have zero live self-loops and both
     endpoint sides are label-homogeneous.

### Executor / fast-path gate

- **(a) Why composable operators:** All predicates and degree folds live inside
  `MorselPipeline`, `PreparedCrossFilter`, and `degree_count` rather than a new
  top-level rung.
- **(b) Rungs retired / added:** Zero new bespoke rungs; subsumes high-cardinality
  5–6 hop counts and anti-join chains under `MorselPipeline`.
- **(c) Predicate evaluator:** Single-variable predicates continue through
  `NodeBytecode` ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md))
  unchanged; only two-slot node identity and 1-hop edge existence are handled by
  `CrossSlotFilter`.
- **(d) Perturbation & edge-case invariants:** Differential and `PROFILE` tests
  cover inline vs clause `WHERE`, `PatternPred` vs `ExistsSubquery`, reversed
  directions, extra inner labels, unknown relationship types, self-loops,
  parallel edges, uncommitted transaction overlay inserts/deletes, and tight
  memory budgets.

## Alternatives considered

- **Add a dedicated anti-join or 6-hop count rung.** Rejected: duplicates
  morsel streaming, `NodeBytecode` filtering, and `ExpandInto` logic and
  violates the composable-operator policy.
- **Evaluate `EdgeExists` by materializing a `Row` and calling the general
  `eval_exists_query`.** Rejected: allocates per-row maps and re-scans full
  adjacency lists per candidate instead of sharing a bounded sorted `CsrCache`
  with `O(log deg)` probes.
- **Allow `Direction::Both` in `ProvenHop` when self-loops exist.** Rejected:
  `typed_adj_len_ids(..., Both, ...)` sums `out + in`, double-counting
  self-loops relative to openCypher's single undirected traversal.

## Consequences

- High-cardinality 5–6 hop chains and 2-hop/3-hop anti-join queries stay on
  `MorselPipeline` with bounded `O(k * BATCH_ROWS)` memory and `O(1)` head/tail
  degree folding instead of falling back to `Walker`.
- Uncommitted write overlays remain exact because `EdgeExists` disables the
  base-degree-0 shortcut when `has_write_overlay()` is true and `CsrCache`
  reads through `ExecGraph::try_for_each_hop_resolved`.
- Concurrent writes during `BothEndDegreePlan` or `TerminalHopCount` cleanly
  invalidate via the shared `write_epoch` and fall back to the MVCC-versioned
  `MorselPipeline`.
