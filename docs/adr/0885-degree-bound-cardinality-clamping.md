---
type: adr
area: planner
claim: 5f06bb40a12846f0a6b74541f9fba5771701b4d0
date: 2026-12-10
deciders: the maintainers
name: 0885-degree-bound-cardinality-clamping
status: accepted
tags:
  - planner
  - cardinality
  - estimates
  - wcoj
title: Clamp hop cardinality estimates with degree-product upper bounds and pigeonhole lower bounds
REFERENCES:
  - "[[adr/0737-planner-owned-cost-based-match-strategy]]"
  - "[[adr/0749-wcoj-multi-way-csr-intersect]]"
---

# ADR-0885: Clamp hop cardinality estimates with degree-product upper bounds and pigeonhole lower bounds

## Context

The planner already maintains per-`(label, rel_type, direction)` degree
summaries (`DirectionalDegreeStats`: exact live `edges`, exact `label_rows`,
high-water `max_degree`, log2-bucket `tail`, and high-water second moment
`sum_sq`), plus Markov-2 `two_hop_count` counters.

Three cardinality paths can still drift outside mathematically provable bounds:

1. **Two-hop conditional scaling (`walk_hops`):** `conditional_two_hop_fanout`
   (`two_hop_count / prev_edges`) is applied via `scale_rate` without an upper
   bound. When `two_hop_count` or `prev_edges` is skewed or drifted, the
   projected output can exceed `frontier * max_degree`.
2. **Post-delete high-water `sum_sq` drift (`size_biased_degree` and WCOJ
   `conditional_hub_fanout`):** `sum_sq` is maintained as a high-water mark
   across deletes. After hub edges are deleted, `edges` decreases while
   `sum_sq` stays elevated, allowing `sum_sq / edges` to exceed `max_degree`
   by orders of magnitude and distort WCOJ vertex ordering.
3. **Distinct-seed lower bounds and fixed-point scaling (`walk_work`):**
   `walk_work` multiplies seed rows by `WORK_SCALE = 1_000`, so capping
   against unscaled `dstats.edges` distorts small graphs. Conversely, when a
   distinct frontier `F` covers a large share of `N = label_rows` with bounded
   maximum degree `M = max_degree`, the remaining `N - F` nodes can hold at
   most `(N - F) * M` edges — proving a non-trivial pigeonhole minimum of
   `edges - (N - F) * M` edges on the frontier.

## Decision

Add scale-invariant, zero-storage bound methods directly on
`DirectionalDegreeStats` and apply them at every degree-scaling site in
`relate-planner`:

1. **Degree-product upper bound (`LpBound` `L_∞` norm):**
   - For any frontier of `F` rows scaled by `scale` (`1` for `walk_cost`,
     `WORK_SCALE` for `walk_work`), every row has at most `max_degree`
     incident edges: `deg_cap = F * max_degree`.
   - When `distinct_seeds` is true, total incident edges cannot exceed
     `edges * scale`: `upper = min(deg_cap, edges * scale)`.
   - When `edges == 0` or `label_rows == 0`, `upper = 0`.
2. **Pigeonhole lower bound (distinct-seed frontiers):**
   - When `distinct_seeds` is true and `max_degree > 0`, the excluded
     `N * scale - F` nodes hold at most `(N * scale - F) * max_degree` edges,
     so `lower = saturating_sub(edges * scale, (N * scale - F) * max_degree)`.
   - When `F == N * scale` (full-label scan), `lower == upper == edges * scale`
     (exact).
   - For non-distinct path frontiers (`HopRows::Paths`), `lower = 0`.
3. **Size-biased and conditional hub-fanout clamp:**
   - `DirectionalDegreeStats::size_biased_degree()` clamps `sum_sq / edges`
     to `<= max_degree` whenever `max_degree > 0`, restoring the exact
     distribution invariant `∑ d² / ∑ d ≤ max(d)` even after deletes.
   - `wcoj_cost::conditional_hub_fanout` likewise caps `conditional_two_hop_fanout`
     at `max_degree`.
4. **Single canonical implementation:**
   - `DirectionalDegreeStats::{upper_bound, lower_bound, clamp_estimate}` is
     the sole owner of these bounds; `walk_cost::priced_degree_for_type`,
     `walk_cost::walk_hops` (`two_hop_scaled`), and `walk_cost::step_var_length`
     all route through it.

## Consequences

- **Zero storage or runtime overhead:** uses only the existing
  `(edges, label_rows, max_degree)` counters already read at plan time.
- **Scale invariance:** `walk_work` (`WORK_SCALE = 1_000`) and `walk_cost`
  (`scale = 1`) agree identically on small and large graphs alike.
- **Delete resilience:** WCOJ vertex ordering and multi-hop walk pricing can no
  longer be poisoned by post-delete high-water `sum_sq` or inflated
  `two_hop_count` ratios exceeding `max_degree`.
- **Non-goals (deferred to separate ADRs):** budgeted seeded sampling for
  high-uncertainty patterns and runtime-feedback replanning remain separate
  decisions.
