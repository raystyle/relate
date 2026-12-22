---
type: adr
area: engine
claim: 2f29dba9567b61d7dc9e408799364c0ed6de8009
date: 2026-12-08
deciders: Relate maintainers
name: 0838-point-index-seek-plan-narration
status: accepted
tags:
  - index
  - planner
  - geospatial
title: A POINT-index start is named and priced in the plan tree as an index seek
REFERENCES:
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0363-query-notifications]]"
  - "[[adr/0486-range-index-starts]]"
  - "[[adr/0549-point-index-rtree-via-rstar]]"
---

# 0838: A POINT-index start is named and priced in the plan tree as an index seek

## Context

A distance or bounding-box predicate on a POINT-indexed label is served by
the R-tree ([ADR-0549](./0549-point-index-rtree-via-rstar.md)): a query
that reads 28 rows of a 300,000-row label runs in under a millisecond. The
plan tree does not say so. The start narrates as the fused
`NodeByLabelScan`, estimated at the whole label, `EXPLAIN` names no index,
and the estimate then drives two notices that do not apply: the eager
aggregation threshold and, under `PROFILE`, the 10x estimation miss. A
RANGE-indexed start gets the opposite treatment
([ADR-0486](./0486-range-index-starts.md)): a seek operator naming the
index, and the seek's own count as the estimate.

The cause is that the narration derivation of ADR-0486 recognizes only the
RANGE index's equality and comparison conjuncts; a spatial start is chosen
by the executor's funnel at run time and never reaches the plan tree.

## Decision

A single-pattern `MATCH` whose start element has a single static label and
a servable spatial conjunct on a POINT-indexed `(label, property)` pair
narrates as an index seek, with the same gates, fallbacks and ordering as
ADR-0486's.

- **Predicate set.** `point.distance(<var>.<prop>, <origin>) <op> <bound>`
  with `<`, `<=`, `>`, `>=` (operand-symmetric in the two points, the
  comparison oriented so the distance is the bounded side), and
  `point.withinBBox(<var>.<prop>, <lo>, <hi>)`. Origin and bounds resolve
  at plan time as literals or parameters, the resolution the seek count
  already uses; a row-bound origin has no plan-time count and keeps the
  fused narration.
- **Operator and details.** The operator is `NodeIndexSeekByRange`, the
  name Neo4j gives a POINT-index seek over a distance or bounding-box
  window; no new operator name enters the vocabulary. The details line
  leads with `POINT INDEX <var>:<Label>(<prop>) WHERE <predicate>` in
  place of `RANGE INDEX …`, the predicate as spelled. The index kind in
  the line tells the two seek kinds apart.
- **Ordering.** When a RANGE seek and a POINT seek both apply, the RANGE
  seek names the operator, the order the executor's funnel already uses
  for the same start.
- **Estimate.** The seek's own count: the R-tree's candidate set for the
  window, taken through a `Graph::pattern_spatial_rows` helper beside
  `pattern_range_rows`, over the same lookup the funnel runs. The
  tree's `estimated_rows`, and therefore the eager-aggregation and
  estimation-miss notices ([ADR-0363](./0363-query-notifications.md)),
  read that count; the narration and the estimate gate on one `Option`, as
  in ADR-0486.
- **Stats seam.** The count is read through `PlanStats`, the crate-private
  plan-tree contract, as a defaulted method that answers `None`. The public
  `PatternStats` trait and the planner's ladder are unchanged: the ladder
  already prices the label, and the executor already starts at the index.
  This decision changes what the plan says, not which start runs.
- **Recognizer.** The plan tree spells the two predicate shapes once in
  `relate/relate/src/plan_node/seek.rs`. It is a twin of the executor's
  run-time recognizer, which evaluates against a row and cannot run at plan
  time — the planner/executor duplication ADR-0486 already tracks for the
  comparison conjuncts.

## Alternatives considered

- **A new operator name (`NodeIndexSeekBySpatial`).** Rejected: the client
  vocabulary follows Neo4j's ([ADR-0486](./0486-range-index-starts.md)),
  and a new name makes tooling that reads Neo4j plans special-case this
  engine.
- **Price the spatial level in the planner's ladder.** Out of scope: the
  executor already chooses the index start, and the reported failure is the
  plan's narration and notices, not a wrong start. A ladder level is a
  separate decision with its own ordering consequences.
- **Add the count to the public `PatternStats` trait.** Rejected for now:
  it widens a public trait to serve a plan-tree-only read.

## Consequences

- `EXPLAIN` and `PROFILE` show the POINT index driving the start, with its
  own row estimate, and no eager or estimation-miss notice computed from
  the label size.
- A spatial predicate without a POINT index, a row-bound origin, or a
  predicate outside the set above keeps today's fused narration.
- The cli, bolt, http and rust operator tables document the POINT details
  line in the same change as the code, and the geospatial guide points a
  reader at the plan line that confirms the index is used.
- Pinned by plan-tree tests over the point seek, the range seek and a
  plain label scan, an integration test over `EXPLAIN`/`PROFILE` and the
  notices, and the syntactic perturbations of the predicate.
