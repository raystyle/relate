---
type: adr
area: planner
claim: 6dda37a1968f0c836f4096e9580ba4e21c054f67
date: 2026-12-11
deciders: the maintainers
name: 0889-budgeted-walk-sampling
status: accepted
tags:
  - planner
  - cardinality
  - estimates
  - sampling
title: Opt-in fixed-seed budgeted walk sampling for high-uncertainty pattern orientation
REFERENCES:
  - "[[adr/0737-planner-owned-cost-based-match-strategy]]"
  - "[[adr/0885-degree-bound-cardinality-clamping]]"
---

# ADR-0889: Opt-in fixed-seed budgeted walk sampling for high-uncertainty pattern orientation

## Context

Even with exact directional degree statistics (`DirectionalDegreeStats`),
Markov-2 two-hop counts, and degree-bound / pigeonhole clamping (ADR-0885),
label-level averages cannot distinguish a specific hub vertex from a
low-degree vertex when the degree distribution is heavily skewed.

For example, when 1,000 `:User` nodes have 500 `:FOLLOWS` edges all attached
to a single hub (`User {id: 1}`), the label-level average degree is `0.5`
while `max_degree` is `500` (`uncertainty = max_degree / avg_degree = 1000.0`).
In a multi-hop chain anchored at both ends:

```cypher
MATCH (u:User {id: 1})-[:FOLLOWS]->(t:Topic)-[:IN_CAT]->(c:Cat)<-[:TAG]-(p:Post {id: 1})
RETURN t.id, c.id
```

if `:Post` has uniform `:TAG` degree `5.0`, label-level averages price the
`:User` start at `0.5` and `:Post` at `5.0`, choosing the 500-edge hub and
walking ~100× more edges than starting from `:Post {id: 1}`.

Always running graph probes during planning would add plan-time latency on
every query, including uniform graphs where static statistics are already
exact.

## Decision

Add an **opt-in, deterministic, fixed-seed budgeted walk sampler** controlled
by the `RELATE_PLAN_SAMPLE_BUDGET` environment variable:

1. **Default off (`0`):** Unset, invalid, or `0` disables sampling completely
   with zero plan-time probes and zero overhead.
2. **Bounded opt-in budget (`1_000`–`100_000` lookups):** Any positive budget
   is clamped to `[1_000, 100_000]` index/adjacency lookups
   (`relate_core::{PLAN_SAMPLE_BUDGET_ENV, MIN_PLAN_SAMPLE_BUDGET, MAX_PLAN_SAMPLE_BUDGET, resolve_plan_sample_budget}`).
   A thread-local scoped helper (`with_plan_sample_budget`) propagates across
   `Connection::run_on_worker` so tests and callers can scope the budget
   without mutating process environment state.
3. **High-uncertainty gate (`uncertainty >= 10.0`):** In
   `relate-planner::order::choose_orientation`, sampling only fires when
   `budget > 0` and at least one orientation has peak hop-degree skew
   `max_degree / avg_degree >= 10.0`. Uniform graphs never pay probe cost.
4. **Deterministic fixed-seed Horvitz–Thompson / wander-join probe:**
   `PatternStats::sample_walk_work(path, reverse, where_conjuncts, budget)`
   (implemented in `relate-executor::exec::walk_sampler`) uses a fixed-seed
   `SplitMix64` PRNG (`0x5245_4C41_5445_534D ^ u64::from(reverse)`), draws up
   to 64 admitted start candidates from `node_candidate_stream`, checks
   exact `O(1)` `typed_adj_len` at each hop, and samples random neighbor hops
   until the lookup budget is exhausted. The orientation with strictly lower
   sampled work wins; ties fall through to the static cost tuple.
   The probe runs once at plan time inside `order::choose_orientation`
   (never per input row during execution).

## Consequences

- **Measured win on skewed hub chains:** On the 1,000-user / 500-edge hub vs
  5-edge uniform `:Post` 3-hop chain (`plan_budgeted_sampling.rs`), opting
  into `budget = 1_000` flips the `NodeIndexSeek` anchor from `u:User(id)`
  to `p:Post(id)` and cuts `PROFILE` `db_hits` from `2,501` to `28`
  (**89× reduction**) while staying on `MorselPipeline`.
- **Reproducibility:** Because the PRNG seed is fixed and only depends on the
  orientation bit, repeated plans on the same graph snapshot produce identical
  orientations and `db_hits`.
- **Zero default regression:** When `RELATE_PLAN_SAMPLE_BUDGET` is unset or
  `0`, no graph lookups occur during planning.
- **No external dependencies:** Uses an inline `SplitMix64` generator.
