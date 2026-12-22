---
type: adr
area: infra
claim: 4fcc6529ccd65fe39a8c56f668fc099810fdab5d
date: 2026-12-20
deciders: Relate maintainers
name: 0962-metamorphic-nightly-lane
status: accepted
tags:
  - testing
  - nightly
title: A nightly metamorphic lane checks mutated queries under per-operator relations
REFERENCES:
  - "[[adr/0144-graph-examples-differential-suite]]"
  - "[[adr/0268-proptest-property-testing]]"
---

# 0962: A nightly metamorphic lane mutates seed queries and checks results under per-operator relations

## Context

The expand-workload tooling carries mechanical query mutation operators
(`mutate_queries.py`) that grow a workload by string surgery; the validator
only asks whether a mutant runs. A mutant that runs but returns a wrong answer
passes, so the operators never tested the engine. Differential lanes against a
reference engine ([ADR-0144](./0144-graph-examples-differential-suite.md))
cover answers a reference can give; they say nothing about the relations an
engine must keep between two of its own answers, which is where planner and
operator rewrites break (a direction the planner expands from, a `DISTINCT`
fused into a scan, a paged top-k, a literal against a parameter).

## Decision

Add a scheduled **metamorphic lane** at tier T3: a nightly run, never a pull
request gate, that executes each seed query and a mutant of it against the
engine and compares the two results under the **relation** the operator
guarantees. The oracle is the engine itself, so no reference engine is needed.

### Relations

Each operator is paired with one relation and the preconditions under which it
is sound. A seed that fails a precondition is skipped for that operator, never
weakened.

- **dir-flip** — reversing a whole linear path (node order and every arrow)
  is the same pattern: the bag of rows is equal, and the sequence is equal
  when the seed declares a total order. The operator's plain arrow flip asks a
  different question, so the lane uses the endpoint-swapping form.
- **opt-wrap** — when the base returns rows, turning the leading `MATCH` into
  `OPTIONAL MATCH` keeps the same bag. An empty base makes no claim.
  Aggregates, paging and per-row clauses are excluded.
- **distinct** — `RETURN DISTINCT` returns exactly the set of the plain
  rows, with no duplicates and no more rows than the plain form. Paging and
  ordering are excluded.
- **limit-page** — `SKIP k LIMIT k` returns the expected number of rows, all
  drawn from the unpaged result. Under a declared total order the pages are
  exact slices of the full ordered result. Without an `ORDER BY` there is no
  relation.
- **param-lift** — a literal and the same value as a parameter return the
  same bag (the same sequence under a total order).

**agg-swap** is excluded: it changes the aggregate, so no relation links the
two answers. The remaining operators of the tool are sound but outside this
slice and are follow-ups.

### Oracle and reproduction

The seed queries are templates over a fixed small fixture graph checked in
beside them. A seed number and an index determine one concrete query, so a
divergence reproduces from the seed, the query id and the operator alone. A
divergence is a relation violation, or an error from a mutant whose base ran;
it is written as one JSON line carrying both statements. A deliberately wrong
relation must be caught (a canary runs before every nightly, and a unit test
asserts it), so a blind oracle fails loudly.

### Seed lifecycle

Pinned seeds are checked in and replayed first on every run; they are never
removed without a tracked reason, mirroring the property-test regression
policy ([ADR-0268](./0268-proptest-property-testing.md)). A pinned-seed
divergence fails the lane unless it is listed in the checked-in known list
(template, operator, kind) with its finding recorded. A daily seed, derived
from the UTC date, explores: its divergences never fail the lane and open or
append to one tracking issue. A rotating-seed finding worth keeping is
promoted by adding its seed to the pinned list.

## Consequences

- Engine rewrites get a standing cross-check on answers independent of any
  reference engine; a relation is cheap to add and each is a stated property.
- The lane's reach is bounded by the fixture and templates; widening them
  widens it. Nothing here proves a relation complete, only that violations
  found are real.
- A new operator needs a relation with stated preconditions and a canary-able
  check, or an entry in the excluded list with its reason.
