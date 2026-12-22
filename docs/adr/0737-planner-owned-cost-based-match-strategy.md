---
type: adr
area: engine
claim: 13b1cf54a4dd3c4669ab6f36ffa8884244033578
date: 2026-11-30
deciders: Relate maintainers
name: 0737-planner-owned-cost-based-match-strategy
status: proposed
tags:
  - executor
  - observability
  - pattern-matching
  - perf
  - planner
title: Planner-Owned Cost-Based MatchStrategy Selection and EXPLAIN Parity
REFERENCES:
  - "[[adr/0218-stats-based-match-orientation]]"
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0478-frontier-nfa-qpp-kernel]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0725-composable-hash-join-and-semimasker]]"
  - "[[adr/0732-cross-clause-and-junction-split-hash-join]]"
---

# 0737: Planner-Owned Cost-Based MatchStrategy Selection and EXPLAIN Parity

## Context

Physical operator selection for `MATCH` clauses has historically lived in the
executor's runtime operator ladder: each operator (`FrontierNfa`, batch chain,
contracted kernels, cross-clause `HashJoin`, junction-split `HashJoin`, and the
per-row walker) independently negotiated eligibility at execution time. That
arrangement had three structural flaws:

1. **Fixed precedence instead of cost comparison.** On mixed fixed-plus-varlen
   patterns such as `(p:Person)-[:KNOWS*1..2]->(f:Person)-[:HAS_INTEREST]->(i:Interest {name: 'Rust'})`,
   `FrontierNfa` ([ADR-0478](./0478-frontier-nfa-qpp-kernel.md)) ran ahead of
   junction-split `HashJoin` ([ADR-0732](./0732-cross-clause-and-junction-split-hash-join.md))
   regardless of whether the fixed leg was highly selective or unselective.
   Hard-coding the opposite precedence would merely invert the cliff when the
   varlen leg is tiny and anchored while the fixed leg is large.
2. **Duplicated cost heuristics across crates.** Cross-clause `HashJoin`
   ([ADR-0732](./0732-cross-clause-and-junction-split-hash-join.md)) required
   the morsel aggregate fold to call back into the join module's own cost gate
   at execution time instead of consulting a planner decision made once from
   `PatternStats` ([ADR-0218](./0218-stats-based-match-orientation.md)).
3. **No `EXPLAIN` visibility.** Because the physical strategy was chosen only
   during execution, `EXPLAIN` ([ADR-0344](./0344-query-plan-node-tree-and-per-operator-metrics.md))
   could not report whether a `MATCH` clause would use `HashJoinJunctionSplit`,
   `HashJoinCrossClause`, `HashJoinTwoPattern`, `FrontierNfa`,
   `MorselPipeline`, or `Walker`.

## Decision

1. **Planner-owned `MatchStrategy` on `LogicalPlan`.**
   - Define `MatchStrategy` in `relate-planner` with explicit variants:
     `MorselPipeline`, `FrontierNfa`, `HashJoinTwoPattern`,
     `HashJoinCrossClause`, `HashJoinJunctionSplit`, and `Walker`.
   - Keep `relate-ir` pure AST: store the planned strategy table on
     `LogicalPlan` (`match_strategies: BTreeMap<(usize, usize), MatchStrategy>`
     keyed by `(part_idx, clause_idx)` per stage), populated during
     `plan_stages` immediately after `MATCH` rewrites and pattern ordering.

2. **Cost-based selection driven by `PatternStats`.**
   - **JunctionSplit vs FrontierNfa:** For a single mixed fixed+varlen pattern
     with a valid junction split node and independent leg predicates, compare
     the estimated cost of evaluating the selective fixed leg into a build
     table keyed on the junction variable and probing the varlen leg from the
     matched junction nodes (`fixed_cost + var_from_junction_cost + join_overhead`)
     against expanding the varlen leg directly via `FrontierNfa`
     (`var_unfiltered_cost + fixed_from_var_cost`). Select
     `HashJoinJunctionSplit` only when the fixed leg has a measured
     (non-`Rank`) basis and its split cost is strictly lower; otherwise select
     `FrontierNfa`.
   - **CrossClause HashJoin vs NestedLoop/MorselPipeline:** Track bound
     variables and estimated flowing row cardinality across clauses in each
     part. Use one canonical cost helper in `relate-planner` comparing
     single-pass evaluation from the cheapest measured unshared endpoint plus
     probe stream cost against nested-loop per-row expansion over the incoming
     rows. Both the planner and `relate-executor`'s cross-clause join call this
     single helper.
   - **TwoPattern HashJoin:** For two fixed-length patterns sharing at least
     one node variable and no relationship variables, compare single-pass side-B
     enumeration plus side-A streaming against nested-loop expansion.
   - **Parameter and stats fallback:** Because `GraphStats` resolves bound
     parameters at plan time and inline `WHERE` predicates are hoisted before
     strategy selection, inline `WHERE` vs clause `WHERE` and `$param` vs
     literal receive identical estimates and strategies. Under `NoPatternStats`
     (all `Basis::Rank`), measured-basis gates decline speculative joins and
     fall back to `FrontierNfa` / `MorselPipeline` / `Walker`.

3. **Executor honors `MatchStrategy` with safe runtime fallback.**
   - Thread per-part planned strategies from `LogicalPlan` through the
     statement dispatcher into `match_arm` and `match_clause`.
   - When `HashJoinJunctionSplit` is planned, dispatch to
     `try_junction_split_hash_join` ahead of `FrontierNfa`, supporting both
     build-fixed/probe-varlen (selective fixed leg) and build-varlen/probe-fixed
     orientations while preserving streaming memory discipline
     ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).
   - When `HashJoinCrossClause` is planned, bypass `try_match_folds` in
     `match_arm` so the clause enters `try_cross_clause_hash_join` directly.
   - If any runtime-only precondition declines (e.g., a dynamic non-node value
     in a join column), fall back safely through the remaining operators to the
     walker.

4. **`EXPLAIN` parity.**
   - Thread each clause's `MatchStrategy` from `LogicalPlan` into `plan_node`
     tree construction and render `strategy: <MatchStrategy>` in `MATCH` node
     details so `EXPLAIN` and `PROFILE` report the exact planned strategy.

## Alternatives considered

- **Hard-coding `HashJoinJunctionSplit` ahead of `FrontierNfa` in the executor
  ladder.** Rejected: when the varlen leg is anchored on a single seed and the
  fixed leg is large and unselective, splitting builds a huge fixed table
  instead of expanding a tiny frontier directly.
- **Attaching `MatchStrategy` directly onto `relate_ir::Clause::Match`.**
  Rejected: `relate-ir` is a pure syntax/lowering IR shared across parser,
  validator, and plan cache; physical strategy annotations belong on
  `LogicalPlan`.
- **Adding a new public field to `relate::PlanNode` for strategy rendering.**
  Rejected: rendering the planned strategy in `PlanNode::details` delivers
  immediate `EXPLAIN` text and wire visibility without expanding the public
  Rust struct surface.

## Consequences

- Physical `MATCH` strategy selection is centralized in `relate-planner` and
  driven by `PatternStats` cost comparisons that flip cleanly in both
  directions as cardinalities change.
- `EXPLAIN` output reflects the planned strategy before execution.
- No new bespoke executor fast-path rungs are introduced; existing composable
  `HashJoin` + `SemiMask` ([ADR-0725](./0725-composable-hash-join-and-semimasker.md))
  and `FrontierNfa` operators are orchestrated by the planner.
