---
type: adr
area: engine
claim: 5798f8213170f9563b8da85fd22217c7a5475f89
name: 0902-prefix-and-text-index-starts-named-in-the-plan
status: accepted
tags:
  - index
  - observability
  - planner
title: "STARTS WITH, CONTAINS and ENDS WITH starts served by an index are named as index operators in the plan"
REFERENCES:
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0381-agent-native-plan-schema]]"
  - "[[adr/0486-range-index-starts]]"
  - "[[adr/0838-point-index-seek-plan-narration]]"
  - "[[adr/0894-filter-first-plan-visibility]]"
---

# 0902: `STARTS WITH`, `CONTAINS` and `ENDS WITH` starts served by an index are named as index operators in the plan

## Context

[ADR-0486](./0486-range-index-starts.md) named RANGE-index equality and
comparison starts as `NodeIndexSeek` / `NodeIndexSeekByRange` and
deferred `STARTS WITH`; [ADR-0838](./0838-point-index-seek-plan-narration.md)
did the same for POINT indexes. Two more string predicates are served by
an index at run time and still render as a label scan:

- `STARTS WITH` on a RANGE-indexed property is a prefix window on the
  index. On a TEXT-only pair it was not served at all: the funnel read the
  RANGE index's ordered postings only, so the query scanned the label
  (measured on 100,000 nodes: 15.0 ms with a TEXT index, 13.2 ms with none,
  0.39 ms with a RANGE index), though the TEXT index's trigrams already
  answer a prefix of three characters or more as a superset.
- `CONTAINS` and `ENDS WITH` on a TEXT-indexed property are served by the
  index's trigram candidates.

Measured on two labels of 100,000 identical nodes, one indexed: the
indexed label answers `STARTS WITH` in 0.2 ms against 76 ms, `CONTAINS`
in 0.3 ms against 85 ms, `ENDS WITH` in 0.2–0.7 ms against 75 ms, and
`EXPLAIN` / `PROFILE` render `NodeByLabelScan … WHERE filter` for both. A
reader cannot tell an index start from a scan, a plan-walking client
misprices it, and the label-sized estimate drives the same two notices
[ADR-0838](./0838-point-index-seek-plan-narration.md) found misfiring: the
eager-aggregation threshold and the `PROFILE` estimation miss.

## Decision

1. **`STARTS WITH`** narrates as the existing `NodeIndexSeekByRange`.
   On a RANGE index the details read
   `RANGE INDEX n:L(p) WHERE n.p STARTS WITH 'x'`. A pair with only a
   TEXT index serves the prefix from its trigram postings (a candidate
   superset the residual narrows, exactly as `ENDS WITH` is served),
   reusing the structure the index already keeps — no prefix map, storage
   or memory is added — and the details read `TEXT INDEX n:L(p) WHERE …`.
   The executor tries the RANGE index first; a prefix shorter than three
   characters has no trigram and stays a scan.
2. **`CONTAINS` and `ENDS WITH` on a TEXT index** narrate as two new
   operators with Neo4j's names, `NodeIndexContainsScan` and
   `NodeIndexEndsWithScan`, details `TEXT INDEX n:L(p) WHERE n.p CONTAINS 'x'`
   (likewise `ENDS WITH`). The plan document stays `relate.plan/v1`; the
   change is two new operator-name values.
3. **One eligibility fact.** The narration decides through the executor's
   own gate, read through the plan statistics seam as
   [ADR-0894](./0894-filter-first-plan-visibility.md) does, never a second
   copy of the rule: a start the executor would not serve from the index
   — no such index, the wrong index kind (`CONTAINS` or `ENDS WITH` on a
   RANGE index), a needle too short for a trigram, a non-literal or parameter bound the
   funnel cannot resolve — keeps `NodeByLabelScan`. A start the executor
   serves is always named.
4. **The estimate follows the seek.** The start's estimated rows are the
   index's own count for the window or candidate set (the prefix window's
   posting length; the trigram candidate count, or the existing `CONTAINS`
   estimate where the index does not expose one), never the label count.
5. **Batch and morsel aware.** The index-named operators keep every
   executed fact the scan carried: the `strategy: MorselPipeline` detail,
   the `[batched]` marker and `Batched` arg when the batch chain ran the
   clause, the kernel rung, and the zone skips. The name replaces only the
   operator type and the seek narration; the facts still come from the
   clause's own metrics, never from the name, so a morsel-parallel or
   batch-chain run of an index start reads the same as before. Plan-shape
   tests pin both facts beside each new name, with the base query and its
   perturbations.
6. **Unchanged.** The executor's funnel, operator metrics, and the other
   shapes (`IN`, fulltext and vector `SEARCH` starts, which have their own
   naming decisions) are not touched.

## Consequences

- `EXPLAIN` and `PROFILE` of these queries show index operators, which
  every consumer keyed on an operator name (plan walkers, gates) now sees
  beside the other seek names.
- Tests, recorded docs examples, and any client that matches
  `NodeByLabelScan` for these shapes see the new names.
- The two notices stop misfiring on these starts.
- Later: a unique-constraint equality still labels as `RANGE INDEX`
  where Neo4j says `NodeUniqueIndexSeek`; that spelling is a separate
  decision.

## Alternatives considered

- **A detail suffix on `NodeByLabelScan`** (`[index: p_name]`). Keeps one
  name but leaves every operator-keyed consumer, `PROFILE`'s estimate and
  the Neo4j vocabulary blind to the index.
- **Naming from the executed rung.** `EXPLAIN` runs nothing, so the name
  must come from the same static gate the executor uses (decision 3).
