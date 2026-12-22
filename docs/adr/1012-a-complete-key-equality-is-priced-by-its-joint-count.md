---
type: adr
area: engine
claim: c20787eca375d88e9ad472b15fdc87c10b3911bf
date: 2026-12-22
deciders: Relate maintainers
name: 1012-a-complete-key-equality-is-priced-by-its-joint-count
status: accepted
tags:
  - planner
  - perf
title: A complete-key equality is priced by the backed-off selectivity of its terms, not its smallest term
REFERENCES:
  - "[[adr/0486-range-index-starts]]"
  - "[[adr/0694-default-selectivity-defaulted-estimate]]"
  - "[[adr/0942-complete-composite-key-equality-seek]]"
---

# 1012: A complete-key equality is priced by the backed-off selectivity of its terms, not its smallest term

## Context

The endpoint ladder prices an indexed equality on the folded property map
(or on the `WHERE` equality conjuncts) at the minimum per-property count: the
tightest term wins and the other priced equalities are dropped, because the
default-selectivity level skips every conjunct the statistics already price.
A lookup on several properties therefore carries the estimate of its loosest
useful term alone. On the Pokec store, `{region: …, age: 25}` over 1,632,803
users has 50,053 rows for the region and 47,215 for the age; the planner
claimed 47,215 rows and the lookup returns 1,507, a 31x over-estimate. Since
ADR-0942 the runtime streams the smallest posting and intersects the rest,
so the estimate was the one number still reading a single term.

## Decision

### Changed

- A node whose equality terms are priced for two or more distinct
  properties is estimated at the label's rows scaled by the exponential
  backoff of the terms' selectivities (`s0 * s1^(1/2) * s2^(1/4) *
  s3^(1/8)`, the most selective first), the same combination ADR-0694's
  level uses for its own conjuncts, now one shared helper. A term's
  selectivity is its tightest per-label count over the label's rows.
- The estimate never exceeds the smallest term: a key cannot match more
  than its tightest property. One term, the same property twice, and a term
  the statistics cannot price keep today's count.
- The pick (`best_seek`) still names the tightest pair and keeps that
  pair's own posting count in `rows`; the joint count rides beside it, and
  the ladder and the narration read it. The plan footprint records the
  posting count, so its drift check compares like with like.
- The joint estimate carries the statistic provenance (label rows scaled by
  key selectivities), never the measured one: EXPLAIN reports it as a
  statistic.

### Rejected

- Full independence (the product). It is exact on the Pokec pair (1.4k
  against 1.5k) but collapses correlated keys toward zero rows, the reason
  ADR-0694 chose the backoff; one policy beats a second combination rule
  for the same conjuncts.
- A composite-index distinct-tuple count. It would be exact for a built
  composite index but no store keeps one, and single-property indexes would
  stay on the model; a later ADR can add it as a more trusted source.

## Consequences

- The Pokec pair estimates 8.3k (5.5x over) instead of 47k (31x).
- Plans that anchor on a multi-property equality see a smaller estimate and
  can choose it as the start more often; the query-latency suite is the
  gate.
