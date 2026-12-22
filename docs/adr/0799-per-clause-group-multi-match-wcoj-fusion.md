---
type: adr
area: engine
claim: 0c9671bf0df2fbca297e4b6e26b418de9915403e
date: 2026-12-06
deciders: Relate maintainers
name: 0799-per-clause-group-multi-match-wcoj-fusion
status: accepted
tags:
  - executor
  - observability
  - pattern-matching
  - perf
  - planner
title: Per-Clause-Group Multi-MATCH WCOJ Fusion
REFERENCES:
  - "[[adr/0218-stats-based-match-orientation]]"
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0737-planner-owned-cost-based-match-strategy]]"
  - "[[adr/0749-wcoj-multi-way-csr-intersect]]"
---

# 0799: Per-Clause-Group Multi-MATCH WCOJ Fusion

## Context

[ADR-0749](./0749-wcoj-multi-way-csr-intersect.md) introduced composable Worst-Case
Optimal Join (WCOJ) multi-way sorted CSR `Intersect` for cyclic fixed-length
patterns within a single `MATCH` clause. However, many real-world and benchmark
cyclic queries — such as LSQB Q3 (a leading single-node anchor
`MATCH (country:Country)` followed by consecutive `MATCH` clauses closing a
triangle of `:KNOWS` edges) and LSQB Q23-style 4-cycle / 5-clause cyclic
queries — express the cycle across multiple consecutive plain `MATCH` clauses
rather than comma-separated patterns inside one `MATCH`.

Three obstacles prevented `WcojIntersect` from engaging on these queries:

1. **Per-clause scope in planning and execution.** Both `plan_part_strategies`
   and the executor inspected one `MATCH` clause at a time, so individual
   acyclic legs could never see the cycle closed by subsequent `MATCH` clauses.
2. **Global `MatchMode` assumption.** OpenCypher specifies that
   `DIFFERENT RELATIONSHIPS` edge uniqueness applies *within each `MATCH`
   clause*, not across separate `MATCH` clauses. Naively merging patterns from
   multiple `MATCH` clauses under a single `DifferentRelationships` mode would
   wrongly forbid cross-clause edge reuse on undirected edges, parallel edges,
   and self-loops.
3. **Single-node pattern rejection.** `plan_wcoj` required `p.nodes.len() >= 2`
   and `!p.rels.is_empty()`, rejecting leading single-node anchors such as
   `MATCH (country:Country)` that only supply labels, property filters, or
   inline `WHERE` predicates to a vertex shared with subsequent clauses.

## Decision

1. **Per-edge `uniqueness_group: Option<u16>` contract.**
   - Add `pub uniqueness_group: Option<u16>` to `WcojEdgeRef` in
     `relate-planner`.
   - For each plain `MATCH` clause at index `clause_idx` in a fused run:
     - `None` when the clause uses `MatchMode::RepeatableElements`, **or** when
       the clause has `<= 1` total edges across all its patterns (uniqueness
       over a singleton edge is vacuously true).
     - `Some(clause_idx as u16)` when the clause uses
       `MatchMode::DifferentRelationships` and has `>= 2` total edges.
   - Replace the single `MatchMode` field on `CompiledWcoj` with per-edge
     `edge_groups: Vec<Option<u16>>` (and precomputed per-level `run_groups`),
     and track `used_rels: Vec<(u16, RelId)>` in `WcojState`.
   - In `count_valid_rel_tuples`, when all `run_groups` at a closing level are
     `None`, compute the exact multiplicity directly as the $O(k)$ product of
     run lengths; when two runs belong to distinct groups (or either is `None`),
     multiply their independent valid counts without overlap subtraction; when
     two runs share `Some(g)`, subtract `(g, rid)` overlap as before.

2. **Single-node anchor pattern admission.**
   - Relax `plan_wcoj_fused` to accept `p.nodes.len() >= 1` with
     `p.rels.len() == p.nodes.len() - 1`. Single-node patterns contribute their
     labels, property maps, and inline `WHERE` predicates to the merged vertex's
     `occurrences` and emit 0 edges. Disconnected single-node patterns remain
     rejected by `is_connected`.

3. **One canonical `collect_fused_wcoj_run` helper shared by planner and executor.**
   - `collect_fused_wcoj_run(clauses, bound, stats)` in `relate-planner` scans
     the maximal contiguous prefix `clauses[0..run_len]` of plain
     `Clause::Match { optional: false, search: None, .. }` clauses, then tries
     prefix lengths `k` from `run_len` down to `1` until `plan_wcoj_fused`
     produces a valid connected cyclic `WcojPlan`.
   - Consecutive plain `MATCH` clauses are inner joins, so all clause-level
     `WHERE` expressions across `clauses[0..k]` are conjoined and partitioned
     into per-vertex `NodeBytecode` filters
     ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)) and
     multi-variable residual conjuncts.
   - Relationship variable reuse across fused `MATCH` clauses is rejected by
     `seen_rel_vars` in `plan_wcoj_fused`, declining cleanly to the standard
     per-clause path.
   - `plan_part_strategies` advances `clause_idx` across fused runs, recording
     `MatchStrategy::WcojIntersect` at the head `(part_idx, clause_idx)`
     ([ADR-0737](./0737-planner-owned-cost-based-match-strategy.md),
     [ADR-0344](./0344-query-plan-node-tree-and-per-operator-metrics.md)) and
     recording fallback strategies for trailing fused clauses in case runtime
     declines (e.g. `rows.len() != 1`).

4. **Counting-mode and push-streaming row-emitting execution.**
   - `try_fold_wcoj_count` uses `collect_fused_wcoj_run`, folds `clauses[0..k]`
     plus the terminal `RETURN count(*)` / `count(v)` at `clauses[k]`, and
     returns `count_fold_tail_consuming(ctx.graph, total, item, k)` so the
     dispatcher skips all `k` trailing clauses.
   - For non-count tails (projections, `ORDER BY`, grouped aggregations,
     `OPTIONAL MATCH`, `WITH`, `LIMIT`), `exec_match_arm` invokes
     `try_wcoj_intersect_fused` when `k >= 2`, opening `MatchCap`,
     `open_match_consumer`, `sinkable_projection`, and `live_from` against
     `&clauses[i + k - 1..]` / `&clauses[i + k..]` and advancing
     `out.skip = (k - 1) + consumed`.
   - Memory and streaming invariants from
     [ADR-0463](./0463-expression-allocation-budget.md) and
     [ADR-0555](./0555-operators-stream-rows-never-accumulate.md) are preserved:
     CSR slices remain capped and workspace-charged, counting mode allocates
     zero `Row`s, and row-emitting mode push-streams directly into downstream
     consumers without materializing intermediate join buffers.

## Consequences

- Multi-`MATCH` cyclic queries (including verbatim LSQB Q3 and LSQB Q23-style
  shapes) plan as `WcojIntersect` and execute via multi-way sorted CSR
  intersection in both serial and parallel counting modes and push-streaming
  row-emitting mode.
- Per-clause `DIFFERENT RELATIONSHIPS` semantics are exact for arbitrary mixes
  of single-edge, multi-edge, and `REPEATABLE ELEMENTS` clauses, with zero
  per-edge uniqueness overhead on singleton-edge clauses.
- No new executor fast-path rung or predicate evaluator is introduced: fusion
  reuses the existing composable `WcojIntersect` operator and `NodeBytecode`.
