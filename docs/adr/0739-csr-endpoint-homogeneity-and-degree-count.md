---
type: adr
area: engine
claim: fca46d61d81fbd56ed6c034841f9f05c9fd5dc55
date: 2026-11-30
deciders: Relate maintainers
name: 0739-csr-endpoint-homogeneity-and-degree-count
status: accepted
tags:
  - executor
  - pattern-matching
  - perf
  - storage
title: O(1) Adjacency Endpoint-Label Homogeneity and Terminal-Hop Degree-Count
REFERENCES:
  - "[[adr/0387-statistics-backed-counting-operator]]"
  - "[[adr/0551-sealed-delta-adjacency-store]]"
  - "[[adr/0693-two-hop-tally-fold]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0727-morsel-batched-multi-hop-pipeline]]"
  - "[[adr/0730-morsel-aggregate-sink]]"
---

# 0739: O(1) Adjacency Endpoint-Label Homogeneity and Terminal-Hop Degree-Count

## Context

Aggregation queries that count incident edges or fixed-length paths over
label-homogeneous relationship types — such as grouped degree queries
(`MATCH (p:Person)<-[:FOLLOWS]-(f:Person) RETURN p.id, count(f)`), ungrouped
or middle-grouped two-hop counts
(`MATCH (a:Person)-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN count(*)`),
and filtered-start multi-hop counts
(`MATCH (a:Person {name: 'Alice'})-[:FOLLOWS]->(b:Person)-[:FOLLOWS]->(c:Person) RETURN b.id, count(c)`)
— currently materialize or walk every edge of the terminal hop(s) even when
every endpoint of the relationship type carries the required label and has no
property filter.

The adjacency store ([ADR-0551](./0551-sealed-delta-adjacency-store.md))
already answers a node's typed adjacency chunk length in `O(1)`, and the exact
count bundle ([ADR-0387](./0387-statistics-backed-counting-operator.md)) already
maintains exact live per-type relationship counts under a single mutex and
consistency window (`ExecGraph::sees_exact_base_stats`). However, two pieces of
information are missing to make `O(1)` degree-count sound:

1. **Endpoint-label homogeneity.** Without knowing whether every live
   relationship of type `T` has start (or end) nodes carrying required label(s)
   `L`, reading `degree(n, dir, T)` could over-count edges whose far endpoint
   lacks `L`.
2. **Self-loop and tombstone cleanliness.** Under
   `MatchMode::DifferentRelationships`, two-hop and terminal-hop counts must
   exclude relationships already used in the path lineage (for same-direction
   two-hop paths, exactly the self-loops on the middle node). In addition, the
   adjacency store retains versioned tombstones in its delta/sealed tiers until
   a wholesale adjacency rebuild, so `typed_adj_len` is exact only for
   relationship types that have no uncompacted deletes, timestamp repositions,
   or reused relationship IDs since the last rebuild.

## Decision

### 1. Exact endpoint-label, self-loop, and clean-adjacency metadata in `CountStats`

Extend `RelCounts` (inside `Graph::count_stats`, guarded by the existing single
mutex and consistency window of [ADR-0387](./0387-statistics-backed-counting-operator.md))
with four vocabulary-bounded fields:

- `start_label_counts: HashMap<(u32, u32), u64>` — exact live count of
  relationships of `type_id` whose start node carries `label_id`.
- `end_label_counts: HashMap<(u32, u32), u64>` — exact live count of
  relationships of `type_id` whose end node carries `label_id`.
- `self_loop_counts: HashMap<u32, u64>` — exact live count of self-loop
  relationships (`start == end`) of `type_id`.
- `dirty_adj_types: HashSet<u32>` — relationship types that have received a
  delete, timestamp reposition, or relationship-ID reuse since the graph was
  created or wholesale-rebuilt (`rebuild_adj`).

Every relationship create/delete seam (`bump_rel_stats` / `fold_rel_stats`),
node label-mutation seam (`apply_incident_pair_counts`), and wholesale rebuild
(`rebuild_count_stats`) maintains these fields in lockstep with
`rel_type_counts` and `pair_counts`, draining zero-count entries on remove.

For a directed hop of resolved types `T` and required static endpoint labels
`L`, a windowed read under `count_stats` proves `O(1)` degree exactness when:

- `ExecGraph::sees_exact_base_stats()` holds (no pending write-overlay
  changes, no active write window, and `pinned_ts == commit_ts`),
- no `tid` in `T` is in `dirty_adj_types`, and
- for every `tid` in `T` and every `lid` in `L`, the directional endpoint
  count equals `rel_type_counts[tid]`.

The same windowed read returns `has_self_loops` (whether any `tid` in `T` has a
non-zero `self_loop_counts` entry) and snapshots a monotonic `write_epoch`
(incremented on every `begin_write_at` and after `abort_write`'s wholesale
rebuild). After the `O(V)` degree loop completes, the reader verifies that
`sees_exact_base_stats()` still holds and `write_epoch` has not advanced; if a
concurrent write started, committed, or aborted during the loop, the helper
declines cleanly (`Ok(None)`) so the MVCC-versioned pipeline answers at
`pinned_ts`.

### 2. Composable `O(1)` degree-count inside the existing morsel and tally paths

Add a shared helper module (`exec/degree_count.rs`) invoked directly inside the
existing composable execution paths — `morsel_agg.rs`
([ADR-0730](./0730-morsel-aggregate-sink.md)), `morsel_pipeline.rs`
([ADR-0727](./0727-morsel-batched-multi-hop-pipeline.md)), and
`kernels/chain_tally.rs` ([ADR-0693](./0693-two-hop-tally-fold.md)) — with no
new top-level executor fast-path rung:

1. **1-hop degree count** (inside `morsel_agg`): for a directed 1-hop pattern
   grouped on one endpoint (or ungrouped) with pure non-distinct `count`
   aggregates and an unfiltered, label-homogeneous far endpoint, iterate the
   admitted anchor nodes (evaluated through `NodeBytecode`,
   [ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)) and read
   `typed_adj_len` in `O(1)`. Zero-degree nodes are skipped to preserve inner
   `MATCH` semantics.
2. **2-hop degree-product count** (inside `kernels/chain_tally` for ungrouped
   and `morsel_agg` for middle-node grouped): for a directed 2-hop pattern
   where both outer endpoints are unfiltered and label-homogeneous and no
   `expand_into` or repeated rel variable is present, iterate admitted middle
   nodes `b` and accumulate:
   - same-direction hops (`->` then `->`, or `<-` then `<-`):
     `deg1(b) * deg2(b) - self_loops(b, T1 ∩ T2)` (zero overlap work when
     `has_self_loops` is false),
   - opposite-direction hops (`->` then `<-`, or `<-` then `->`):
     `deg1(b) * deg2(b) - deg(b, side, T1 ∩ T2)`.
3. **Terminal-hop degree short-circuit** (inside `morsel_agg`,
   `kernels/chain_tally`, and `morsel_pipeline::morsel_count`): when a `k`-hop
   chain (`k >= 2`) has a directed, non-`expand_into`, unfiltered,
   label-homogeneous final hop and pure non-distinct `count` aggregates not
   grouping on the final node or relationship, run the morsel pipeline for hops
   `0..k-1` and add `deg(n_{k-1}, dir, T_last) - lineage_overlap` in `O(1)` at
   the penultimate node instead of expanding the final hop's adjacency list.

`PROFILE` tallies (`WalkTallies`) record one read per degree lookup (plus any
self-loop scan hops when self-loops exist), reporting honest `O(V)` `db_hits`.

### Executor gate justification

- **(a) Why existing physical operators cannot express this without degree
  metadata:** `Scan`, `Filter`/`NodeBytecode`, `Expand`, `ExpandInto`,
  `HashJoin`, and `Aggregate` all materialize edge hops during `Expand` (`O(E)`
  for 1-hop, `O(E1 + E2)` for two-hop tally, `O(paths)` for unfactored chains).
  Avoiding edge expansion on unfiltered homogeneous terminal hops requires
  exact endpoint-label homogeneity and clean-adjacency proofs from the store.
- **(b) Rung discipline:** No new top-level rung is added to `match_folds.rs`;
  the helper composes directly inside `morsel_agg`, `morsel_pipeline`, and
  `kernels/chain_tally`, reducing 1-hop and 2-hop counts from `O(E)` /
  `O(paths)` to `O(V)` (>10× on dense graphs, >100× on 2-hop path counts).
- **(c) Predicate reuse:** Anchor and middle-node predicates continue to use
  `PreparedNodeFilter` / `NodeBytecode`
  ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)); no new
  predicate evaluator or subset is introduced.
- **(d) Perturbation invariants:** Differential parity and `PROFILE` tests
  cover inline `{...}` vs `WHERE`, `$param` vs literal, reversed direction
  `(f)-[:T]->(p)` vs `(p)<-[:T]-(f)`, `count(*)` vs `count(var)`, self-loops,
  parallel edges, zero-degree isolated nodes, mixed-label homogeneity decline,
  and uncommitted overlay / committed mutation / checkpoint-reload lifecycles.

## Alternatives considered

1. **Derive homogeneity from `pair_counts` alone.**
   A node carrying multiple labels contributes to multiple `(start, type, end)`
   triples, while an unlabeled endpoint contributes to none, so summing
   `pair_counts` cannot reliably equal `rel_type_counts` even when one side is
   homogeneous. Rejected because `start_label_counts` and `end_label_counts`
   give an exact per-side count with zero ambiguity.
2. **Maintain exact per-node live degree counters in `TypedAdj` across deletes.**
   Tracking per-node live counts inside adjacency chunks would add write-path
   overhead and MVCC versioning complexity to every delete and fold. Tracking
   `dirty_adj_types` at the type level keeps deletes `O(1)`, stays 100% exact
   by declining dirty types until `rebuild_adj`, and imposes zero per-node
   memory overhead. Rejected for unnecessary write-path and MVCC complexity.
3. **Add a dedicated top-level degree-count rung in `match_folds.rs`.**
   A separate rung would duplicate `RETURN` projection, `SingleNode` grouping,
   `NodeBytecode` filtering, and `ORDER BY`/`LIMIT` handling already owned by
   `morsel_agg` and `morsel_pipeline`. Rejected in favor of composing directly
   inside the existing morsel and tally paths.

## Consequences

- Grouped 1-hop degree queries, ungrouped and middle-grouped 2-hop path counts,
  and filtered-start terminal-hop counts execute in `O(V)` degree lookups
  instead of `O(E)` or `O(paths)` edge walks when endpoints are homogeneous and
  adjacency is tombstone-free.
- Any uncommitted write overlay, concurrent write, mixed-label endpoint,
  filtered endpoint, undirected hop, `expand_into` cycle, or uncompacted
  delete on the queried relationship type declines cleanly to the existing
  MVCC-versioned pipeline with identical results.
- `RelCounts` carries three small vocabulary-bounded maps and one
  vocabulary-bounded set, maintained on every relationship and label mutation
  seam and rebuilt wholesale on restore/abort.
