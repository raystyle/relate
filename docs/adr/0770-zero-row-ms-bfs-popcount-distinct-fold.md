---
type: adr
area: engine
claim: 89afc5d564023824d303354ebb6f8ad4af94a8fb
date: 2026-12-03
deciders: Relate maintainers
name: 0770-zero-row-ms-bfs-popcount-distinct-fold
status: accepted
tags:
  - executor
  - pattern-matching
  - perf
title: Zero-Row MS-BFS Popcount Distinct Fold
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0478-frontier-nfa-qpp-kernel]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0753-frontier-multi-source-bit-parallel-bfs]]"
---

# 0770: Zero-Row MS-BFS Popcount Distinct Fold

## Context

Ungrouped distinct-endpoint count queries over multi-hop chains and quantified
var-length patterns are a core graph analytics workload:

```cypher
MATCH (a:Person)-[:KNOWS]-(b:Person)-[:HAS_INTEREST]->(t:Tag)
WITH DISTINCT a, t
RETURN count(*)
```

```cypher
MATCH (a:Person)-[:KNOWS*1..3]-(b:Person)
WHERE a <> b
RETURN count(DISTINCT a), count(DISTINCT b)
```

[ADR-0753](./0753-frontier-multi-source-bit-parallel-bfs.md) introduced 64-lane
bit-parallel Multi-Source BFS (`MsBfsWorkspace`) for flat 1-state `FrontierNfa`
traversals, amortizing adjacency scans across up to 64 concurrent sources.
However, even when MS-BFS ran underneath `try_frontier_rows`, the existing
pipeline still had to:

1. **Unpack every set bit in every arrived `u64` mask into individual `(source, target)` rows** (`Value::Node` allocations + `Row` maps), and
2. **Materialize or hash-deduplicate every `(source, target)` pair** in `serve_parked_pairs` (when feeding an irrevocable `RowFold`) or in a downstream `WITH DISTINCT` hash barrier + `Aggregate` operator.

### Why existing composable operators cannot express this query class

Per the executor specialization policy:

- **(a) Why composable physical operators (`Scan`, `Filter`/`NodeBytecode`, `Expand`, `ExpandInto`, `HashJoin`, `SemiMasker`, `Aggregate`) cannot express this without `O(|pairs|)` materialization:** Composable row/morsel operators communicate through streams of `(source, target)` bindings (or bounded row batches). Answering `WITH DISTINCT a, t RETURN count(*)` or `RETURN count(DISTINCT a), count(DISTINCT t)` through composable operators requires emitting every reachable `(a, t)` pair (or every multi-hop path into a `WITH DISTINCT` hash table), paying `O(|pairs|)` row construction, hashing, and memory proportional to the reachable pair set (`|S| × |T|`). By contrast, a 64-lane MS-BFS bitmask word already encodes up to 64 distinct `(source, target)` pairs simultaneously; reducing it directly via `u64::count_ones()`, a per-chunk 64-bit `chunk_reached_srcs` accumulator, and an optional `O(span / 8)` target bitset yields exact pair counts, distinct-source counts, and distinct-target counts with zero row construction, zero pair hashing, and `O(span)` memory — 10x–100x faster and independent of `|pairs|`.
- **(b) Which existing path it subsumes:** This fold subsumes the parked-pair `serve_parked_pairs` / row-materializing `DistinctEndpoints` → `Aggregate` path (and the `MorselPipeline` → `WITH DISTINCT` hash barrier → `Aggregate` path for eligible fixed-length chains) on ungrouped distinct-endpoint count queries, while extending the existing `MsBfsWorkspace` and `sweep_chunk` substrate from [ADR-0753](./0753-frontier-multi-source-bit-parallel-bfs.md) rather than introducing a separate traversal engine.

## Decision

Add `try_fold_ms_bfs_distinct` in `exec/frontier/ms_bfs/distinct_fold.rs` as a
rung on `ANY_MODE_RUNGS` in `exec/match_folds.rs`, attributed to
`KernelRung::FrontierNfa` in `PROFILE`.

### 1. Admitted clause shapes

Gated on a single empty entering row (`rows == [&Row::new()]`), non-optional,
non-`SEARCH` single-pattern `MATCH`, and frontier not stood down:

- **Shape A (`consumed_after = 2`):**
  `MATCH <pattern> [WHERE ...] WITH DISTINCT <1 or 2 endpoint vars> RETURN <counts>`
  where both `WITH` and `RETURN` are ungrouped, unordered, unpaged, and `WITH`
  has no `WHERE`:
  - Both `{Start, Target}` projected: `count(*)` / `count(start)` / `count(target)`
    → `Pairs`; `count(DISTINCT start)` → `DistinctStart`; `count(DISTINCT target)`
    → `DistinctTarget`.
  - Only `{Target}` projected: `count(*)` / `count(target)` / `count(DISTINCT target)`
    → `DistinctTarget`.
  - Only `{Start}` projected: `count(*)` / `count(start)` / `count(DISTINCT start)`
    → `DistinctStart`.
- **Shape B (`consumed_after = 1`):**
  `MATCH <pattern> [WHERE ...] RETURN <count(DISTINCT start) / count(DISTINCT target)>`
  (strictly `DISTINCT` counts; non-distinct `count(*)` / `count(v)` decline
  because they count paths/trails).

### 2. Two traversal arms sharing one `PopcountAcc`

1. **Quantified var-length arm:** Compiles via `compile_frontier` with
   `Consumer::DistinctEndpoints { pair: BoundaryPair::Unconstrained }` (which
   promotes `pair` to `BoundaryPair::Distinct` on `s <> t`), verifies
   `ms_bfs::eligible`, scans seeds via `frontier_run::seeds`, runs `sweep_chunk`
   in 64-lane chunks, strips self-bits via `SeedLookup` when `pair == Distinct`,
   evaluates `Memoized(&contract.target)` once per reached node, and feeds
   `(v, emit_lanes)` to `PopcountAcc`.
2. **Fixed-length chain arm (`hops.len() >= 2`):** Compiles via
   `kernels::matcher::compile_chain`, requires all `expand_into.is_none()`,
   `cross_filters` either empty or a single `NodeSlotCmp { op: Neq }` between
   slot `0` and slot `hops.len()`, and `ms_bfs::span_fits`. Under
   `MatchMode::DifferentRelationships`, proves edge uniqueness either by
   pairwise-disjoint `RelTypes` across all hops (`RelTypes::is_disjoint`) or by
   `hops.len() == 2 && pair == BoundaryPair::Distinct` (which makes reusing the
   same edge impossible); under `MatchMode::RepeatableElements`, any `hops.len() >= 2`
   is valid. Propagates 64-lane bitmasks level by level in `MsBfsWorkspace`
   without a `visited` table, checking `Memoized(&hop.target)` once per distinct
   reached node per level, enforcing `cancel_tick()?` and `FRONTIER_WALK_BUDGET`.

### 3. Charged popcount accumulator (`PopcountAcc`)

- `pair_count: u128` accumulated via `u128::from(lanes.count_ones())`.
- `distinct_src: u128` accumulated per chunk via `chunk_reached_srcs |= lanes`
  and `chunk_reached_srcs.count_ones()` at chunk end.
- `distinct_dst: u128` tracked with a dense `Vec<u64>` bitset allocated and
  charged via `WorkspaceCharge::retain_with` ([ADR-0463](./0463-expression-allocation-budget.md))
  **only** when `DistinctTarget` is requested.
- Final counts convert via `i64::try_from`, declining cleanly on overflow.

## Consequences

- Ungrouped distinct-endpoint counts over eligible quantified var-length
  patterns and fixed-length chains execute with zero intermediate row
  materialization, zero pair hashing, and `O(span)` charged workspace memory
  independent of reachable pair count.
- `PROFILE` reports `KernelRung::FrontierNfa` and frontier edge-visit / cell /
  endpoint counters uniformly across both arms.
- Any shape outside the proven admission or edge-uniqueness rules declines
  cleanly to the existing operator ladder with identical answers.
