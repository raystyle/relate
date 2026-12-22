---
type: adr
area: engine
claim: b16a868ebd7cf6c2919d177d3326bf1ca70cc703
date: 2026-12-03
deciders: Relate maintainers
name: 0769-star-degree-product-folding-and-streaming-optional-match
status: accepted
tags:
  - executor
  - pattern-matching
  - perf
title: General N-Arm Star Degree-Product Folding and Streaming OPTIONAL MATCH
REFERENCES:
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0727-morsel-batched-multi-hop-pipeline]]"
  - "[[adr/0739-csr-endpoint-homogeneity-and-degree-count]]"
---

# 0769: General N-Arm Star Degree-Product Folding and Streaming OPTIONAL MATCH

## Context

Two high-cardinality graph query shapes remained outside the fast `O(V)` degree
folding and streaming execution paths:

1. **Multi-arm star and optional-star count queries.** [ADR-0739](./0739-csr-endpoint-homogeneity-and-degree-count.md)
   introduced `O(1)` adjacency endpoint-label homogeneity proofs (`ProvenHop`)
   for 1-hop, 2-hop, and terminal-hop chain counts. However, comma-separated
   `N`-arm star queries radiating from a single hub node — such as four-arm
   message stars with disjunctive relationship types
   (`MATCH (:Tag)<-[:Post_hasTag_Tag|:Comment_hasTag_Tag]-(m:Message)-[:HAS_CREATOR]->(:Person), (:Comment)-[:REPLY_OF]->(m), (m)<-[:LIKES]-(:Person) RETURN count(*)`)
   and optional-star queries with trailing `OPTIONAL MATCH` clauses
   (`MATCH ... OPTIONAL MATCH ... OPTIONAL MATCH ... RETURN count(*)`) —
   declined single-pattern chain folding and fell back to full edge-by-edge
   enumeration, whose work grows as the product of arm degrees per hub rather
   than `O(V)`.
2. **Unbounded retention on `OPTIONAL MATCH` feeding aggregation.** Under
   [ADR-0555](./0555-operators-stream-rows-never-accumulate.md), plain `MATCH`
   clauses stream rows into downstream stages and aggregations via `RowFold`,
   never holding the intermediate cross-product in memory. `OPTIONAL MATCH`
   was excluded from both `open_match_consumer` and `match_chain` stages
   because a fold consumes matched rows irrevocably, leaving the walker unable
   to tell whether a driving row had matched at least once before emitting the
   openCypher null-padded row. Consequently, any `OPTIONAL MATCH` that declined
   the degree-product fold (for example due to leaf `WHERE` filters or `sum(...)`
   aggregates) materialized its entire intermediate result into a retained
   `Vec<Row>`.

## Decision

### 1. General N-arm star and optional-star degree-product fold (`StarDegreePlan`)

Extend `exec/degree_count` (split into `exec/degree_count/mod.rs` and
`exec/degree_count/star.rs`) with `StarDegreePlan`, invoked directly at the
head of `morsel_pipeline::try_fold_morsel_count` with zero new top-level rungs
in `match_folds.rs`:

- **Shape admission.** Accepts a head `Clause::Match` (`optional: false`,
  `MatchMode::DifferentRelationships`, `search: None`, single empty entering
  row, kernels not stood down), followed by `0..` `OPTIONAL MATCH` clauses
  (`MatchMode::DifferentRelationships`, `search: None`, `where_clause: None`),
  followed by a terminal `RETURN` with a single ungrouped, unordered, unpaged
  `count(*)` or `count(var)` where `var` is bound in the required `MATCH`
  (declining `count(optional_var)` because openCypher excludes null values).
- **Star decomposition and hub compilation.** Decomposes every plain 1-hop and
  2-hop pattern across the required and optional clauses into 1-hop arms
  radiating from one shared hub variable (`req_arms.len() >= 1`,
  `req_arms.len() + total_opt_arms >= 2`). Merges required hub `NodePattern`s
  via `matcher::merge_nodes`, requires every `OPTIONAL MATCH` hub occurrence to
  carry no properties or inline `WHERE` and a static label subset of the
  required hub's labels, requires distinct unfiltered leaves and non-repeating
  relationship variables, and compiles any required-`MATCH` `WHERE` conjuncts
  over the hub via `compile_node` ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)).
- **Disjointness and consistency proof.** Proves every arm with
  `ProvenHop::prove` (supporting disjunctive relationship types when
  `types_are_complete_filter()`), requires pairwise disjoint `type_ids` within
  the required `MATCH` clause and within each multi-arm `OPTIONAL MATCH` clause
  (allowing overlap across separate clauses because relationship uniqueness is
  per-`MATCH`-clause), and requires a shared `write_epoch`. Sorts arms within
  each clause by ascending total relationship-type count to maximize zero-degree
  short-circuiting.
- **Execution.** Scans hub candidates via `scan_segment`, charges retained
  candidate bytes, filters hubs in `BATCH_ROWS = 1024` batches via
  `filter_nodes_batched`, multiplies required arm degrees (short-circuiting on
  zero) and each optional group's `group_prod.max(1)` using checked `u128`
  arithmetic (falling back on overflow or mid-pass write-epoch invalidation),
  and returns `count_fold_tail_consuming` consuming `opt_clauses.len() + 1`
  trailing clauses.

### 2. Streaming `OPTIONAL MATCH` into `RowFold` and `match_chain`

- **Per-driving-row emission tracking.** In `exec/match_clause.rs`, wrap any
  active `fold: Option<&dyn RowFold>` in a `TrackedFold` holding a `Cell<bool>`
  `emitted` flag (forwarding `offer`, `is_id_ordered_window`, and
  `id_order_saturated`). Reset `emitted` before each driving row; after
  `match_paths`, when `optional && !tracked.emitted.get()`, pad the driving row
  with `bind_pattern_nulls`, apply `finish_match_row` if a sink projection is
  present, and offer the null-padded row directly to `tracked.inner`.
- **Lift the `optional` gate on consumers and stages.** Lift `&& !optional` on
  `open_match_consumer` in `exec/match_arm.rs` (keeping `SEARCH` unchanged),
  and admit `OPTIONAL MATCH` in `exec/match_chain.rs`'s `Transform::Match`
  (skipping `match_limit_cap` and `fold_would_take` when `optional == true`).

## Consequences

- Multi-arm star and optional-star `count(*)` / `count(required_var)` queries
  over label-homogeneous relationship types run in `O(V)` degree reads with
  zero edge traversals and zero row materialization, without adding a new
  top-level executor rung.
- `OPTIONAL MATCH` clauses feeding aggregations or downstream stages stream row
  by row in bounded batches, keeping peak expression memory independent of
  intermediate row count while preserving exact openCypher null-row semantics.
- Queries outside the proven homogeneity, disjointness, or hub-predicate
  envelope decline cleanly to the streaming walker or morsel pipeline with
  identical results.
