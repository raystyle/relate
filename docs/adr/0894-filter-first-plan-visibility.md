---
type: adr
area: engine
claim: 613c98c1010b85d4ba99c18a0e17755abd7a7df3
date: 2026-12-11
deciders: Relate maintainers
name: 0894-filter-first-plan-visibility
status: accepted
tags:
  - executor
  - index
  - observability
  - search
title: Filter-first vector search plan visibility — EXPLAIN states eligibility, PROFILE states engagement
REFERENCES:
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0892-filter-first-vector-search]]"
---

# 0894: Filter-first vector search plan visibility — EXPLAIN states eligibility, PROFILE states engagement

## Context

[ADR-0892](./0892-filter-first-vector-search.md) made the filtered exact
vector search pre-filter candidates on the search filter, and deferred the
plan marker to a follow-up (its point 9). Without one, EXPLAIN renders a
filtered and an unfiltered `SEARCH` identically, and PROFILE's vector-scan
group (`VectorScanValue` / `VectorScanCompanion`, ADR-0424) cannot say
whether the pre-filter served a run.

The marker's accuracy bound is the split inside ADR-0892 §6's engagement
gate: part of it is static (a single-label node vector index, at least one
property filter, no identity filter, the engine switch), part is known
only at run time (the binding variable unbound in the input row, no
pending writes in the view, the served candidate list inside the
engagement bound). A static marker that claimed the path would be wrong on
every run-time decline; a marker that says nothing leaves the path
invisible.

## Decision

EXPLAIN states **eligibility**, PROFILE states **engagement** — two
artifacts, each accurate about its own half of the gate.

1. **The EXPLAIN marker is a `Details` token, never an operator rename.**
   An eligible filtered vector `SEARCH`'s `MATCH` operator carries
   `filter-first: eligible` in its details, beside the existing `SEARCH`
   token. Operator naming stays where-blind (the `NodeByLabelSeek`
   precedent): the operator is the same whether or not the pre-filter can
   engage, so the fact rides the details. Eligibility is the static half
   of the engagement gate, read at plan-tree construction from the one
   executor predicate (`relate_executor::filter_first_plan_eligible`) the
   runtime gate shares every fact with: a `VECTOR INDEX` index spec (never
   a `COMBINE` or fulltext one), a single-label node vector index in the
   committed catalog, at least one filter, no identity filter (the raw
   predicate's entity-filter classification is the prepared `Ids` shape's
   one classifier, so plan and runtime cannot drift), and the
   `RELATE_VECTOR_FILTER_FIRST` switch on. A static decline — an
   unfiltered search, an identity filter, a multi-label or relationship
   index, the switch off — carries no marker.

2. **PROFILE's vector-scan group gains the engagement count.**
   `VectorScanCounters` gains `filter_first`: the exact sweeps the
   pre-filter served. The wire emits it as `VectorScanFilterFirst`, a
   third key in the existing all-or-none group (`VectorScanValue`,
   `VectorScanCompanion`), and the `relate.plan/v1` document carries it as
   `actual.vector_scan.filter_first`. `value_scan` keeps its meaning — the
   exact `Value` sweep, whose arm the pre-filter is — so an engagement
   reads `{value_scan: 1, filter_first: 1}` and every decline reads
   `{value_scan: 1, filter_first: 0}`: the pending-writes view, the
   pre-bound binding, the engagement bound, the switch, and the
   ineligible shapes all report the same zero, the group's
   every-path-named rule already covering "a zero names the path that did
   not serve". The group's presence rule is unchanged (`filter_first`
   never leads: an engagement is an exact sweep).

3. **No new executor rung, no new operator.** The change adds a detail
   token and a counter to the existing `SEARCH` `MATCH` node and the
   existing PROFILE metric group; the composable-operator and
   `NodeBytecode` questions do not arise. Plan-shape tests pin the marker
   under the syntactic perturbations (literal, `$param`, reversed operand,
   an `AND` of two properties) on one operator, and its absence on the
   statically ineligible shapes; PROFILE tests pin `1` on an engagement
   and `0` on each decline class.

## Alternatives considered

- **A static marker claiming engagement** ("filter-first" without the
  eligibility qualifier): wrong on every run-time decline (pending writes,
  the engagement bound, a pre-bound binding) — the plan tree has no
  vector-index resolution of the input row or the view, and inventing one
  would price EXPLAIN with execution facts it never holds. Rejected: the
  marker must say what it can prove.
- **Renaming the operator** (a `FilterFirstVectorScan` operator name):
  breaks the where-blind naming precedent and every plan-shape assertion
  keyed on the operator, and still cannot state the runtime decline.
  Rejected: the fact is a detail, not an operator.
- **A separate `filter_first` wire group beside `vector_scan`:** a second
  presence rule for one fact that is defined only when a scan ran.
  Rejected: the engagement is a property of the sweep, so it rides the
  sweep's group, and the group's all-or-none emission makes the decline's
  zero as observable as the engagement's one.

## Consequences

- `EXPLAIN` of an eligible filtered vector `SEARCH` shows
  `filter-first: eligible` in the `MATCH` operator's details; PROFILE's
  vector-scan group carries `VectorScanFilterFirst` (wire) and
  `actual.vector_scan.filter_first` (`relate.plan/v1`). Every surface that
  renders the group (CLI, HTTP, Bolt, the C ABI's plan document, Python,
  the Java client's typed `PlanVectorScan`) names the third count.
- ADR-0892's consequence "the vector-scan counters are unchanged and no
  new wire key exists" described its own change; this ADR adds the key it
  deferred (see the **Later references** note there).
- The marker is plan-time: a plan cached across an engine-switch flip
  keeps the eligibility it was explained with; the PROFILE counter is the
  run's truth.

## Later references

- [ADR-0893](./0893-filter-first-binary-companion.md): the
  `VectorScanFilterFirst` counter also covers the binary companion's
  survivor-mask arm — set exactly when the mask served the companion's
  sweep (a declined mask, or a mask built for a companion that declines
  the read, reports `0`). The EXPLAIN marker's meaning is unchanged: it
  states the static eligibility of the search's filter, whichever engine
  serves.
