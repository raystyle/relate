---
type: adr
area: engine
claim: 5f2e51f1f0cce01add0728153c9b9e7760f189bf
date: 2026-12-09
deciders: Relate maintainers
name: 0847-zero-hop-cartesian-set-cardinality-count
status: accepted
tags:
  - aggregation
  - pattern-matching
  - performance
title: 0-hop 2-node Cartesian pure counts via set-cardinality inclusion-exclusion
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0730-morsel-aggregate-sink]]"
---

# 0847: 0-hop 2-node Cartesian pure counts via set-cardinality inclusion-exclusion

## Context

Two-pattern 0-hop Cartesian count queries of the form:

```cypher
MATCH (a:L1 ...), (b:L2 ...)
WHERE <pred_a> AND <pred_b> [AND a <> b | a = b]
[WITH a, b]
RETURN count(*) AS pairs
```

appear in cross-product benchmarks (such as `MATCH (p:Prompt), (n) WHERE n <> p
RETURN count(*) AS pairs` and its `WITH p, n` variant on 5,258 nodes, ~2.63M
pairs) and in general graph analytics counting distinct pairs across filtered
or multi-labeled node sets.

### Why composable row-streaming operators cannot express this class sub-quadratically

Any row-streaming composition of `Scan(a) × Scan(b) -> Filter(a <> b) ->
Aggregate(count)` must enumerate every pair in `A × B`, giving `Ω(|A| · |B|)`
work (~2.63M row evaluations, taking 1.0–2.0 s on 5,258 nodes) even when the
only output is a single scalar count. By contrast, set-cardinality
inclusion-exclusion computes the exact answer in `O(|A| + |B|)` — or `O(1)`
from MVCC-exact `CountProbe` statistics — delivering >100×–6,000× speedup on
the entire class of 2-node Cartesian pure counts.

### Relation to existing rungs

This does **not** add a new top-level rung to `match_folds.rs` and does **not**
add a new predicate compiler. It lives inside `morsel_agg`'s 0-hop aggregate
module (`morsel_agg_zero_hop_cartesian.rs`) and reuses the existing composable
primitives: `NodeBytecode` (`PreparedNodeFilter`,
[ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)) for per-side batch
filtering, `CountProbe` (`count_stats.rs`) for `O(1)` MVCC-exact unfiltered
counts, and `WorkspaceCharge` / `map_entries_bytes`
([ADR-0463](./0463-expression-allocation-budget.md)) for bounded intersection
memory accounting.

## Decision

1. **Set-cardinality evaluation for 0-hop 2-node Cartesian pure counts.**
   When `try_fold_morsel_agg` sees two relationship-free single-node patterns
   `(a ...), (b ...)` with distinct unbound (or anonymous) variables, an
   ungrouped pure-count projection (`count(*)`, `count(a)`, `count(b)`), and a
   `WHERE` clause that partitions into single-node predicates on `a`,
   single-node predicates on `b`, outer-only predicates, and optional node
   identity comparisons (`a <> b`, `a = b`):
   - Evaluate any outer-only predicates once up front (returning `0` on `false`).
   - Compute the exact count via set cardinality:
     - Independent (no `a = b` / `a <> b`): `|A| · |B|`
     - `a <> b`: `|A| · |B| - |A ∩ B|`
     - `a = b`: `|A ∩ B|`
     - Contradiction (`a = b AND a <> b`): `0`
   - **Unfiltered `O(1)` and subset shortcuts:** when a side has no predicates
     and `node_population` is `Pop::Any` or `Pop::Label`, read its exact count
     via `count_stats::exact_stats_count` (falling back to `CandidateStream`
     under an active write overlay). When either side is unfiltered `Pop::Any`
     (all live nodes), `other ⊆ all` guarantees `|A ∩ B| == |other|`, avoiding
     set construction and scanning the all-nodes side altogether.
   - **General intersection (`O(|A| + |B|)`):** for arbitrary multi-label
     (`:A:B`), disjunction (`:A|B`), negation (`:!A`), or filtered pairs,
     estimate both sides via `seed_node_count`, stream the smaller side through
     `CandidateStream` + `NodeBytecode` (`PreparedNodeFilter`) into a
     workspace-charged `IdSet<NodeId>` (`workspace::map_entries_bytes`), and
     stream the larger side to tally `|B|` and `|A ∩ B|`.
   - All products and differences use checked `u128` arithmetic bounded by
     `i64::MAX`, raising a typed overflow error rather than wrapping.
2. **Pass-through `WITH` elision before `RETURN`.**
   In `relate-planner` (`rewrite_scopes::elide_passthrough_with_before_return`),
   elide a pure identity pass-through `WITH` (`WITH a, b` / `WITH *` with no
   `WHERE`, `DISTINCT`, `ORDER BY`, `SKIP`, `LIMIT`, renaming, or aggregation)
   directly between a `MATCH` and a non-`*` `RETURN`. This runs on every part
   (entering rows or not) because such a `WITH` preserves row count, row order,
   and every variable binding read by `RETURN`, letting `MATCH ... WITH p, n
   RETURN count(*)` fold directly without an intermediate projection stage.

## Consequences

- `MATCH (p:Prompt), (n) WHERE n <> p [WITH p, n] RETURN count(*)` drops from
  `O(|P| · |N|)` (~1–2 s on 5,258 nodes) to `O(1)` (`< 0.5 ms`, `0` store
  reads from `CountProbe`).
- Filtered and multi-label 2-node Cartesian counts (`:A:B` × `:C|D` with
  `WHERE` predicates on both sides + `a <> b` / `a = b`) drop from
  `O(|A| · |B|)` to `O(|A| + |B|)` with full `NodeBytecode` batching and
  ADR-0463 memory accounting.
- Non-count projections, general cross-node predicates (`a.x > b.x`), and
  same-variable joins cleanly decline to the existing execution paths.
