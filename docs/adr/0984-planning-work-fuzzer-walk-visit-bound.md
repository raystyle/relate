---
type: adr
area: engine
claim: ce6cc83ff39fa7e01f694555481668789d07984e
date: 2026-12-21
deciders: Relate maintainers
name: 0984-planning-work-fuzzer-walk-visit-bound
status: accepted
tags:
  - testing
  - fuzzing
  - ci
title: The planning-work fuzzer also bounds walk visits, counted behind a test-only feature
REFERENCES:
  - "[[adr/0978-deterministic-planning-work-fuzzing]]"
---

# 0984: The planning-work fuzzer also bounds walk visits, counted behind a test-only feature

## Context

[ADR-0978](./0978-deterministic-planning-work-fuzzing.md) bounds a statement's
front-end work by allocations per byte of text. It records that a walk which
repeats work without allocating (a bare nesting of subqueries that mention
no variable) leaves the count flat and escapes the oracle, and that a work
counter on the walk would cover it. A first measurement shows the gap is
real: bare nested existence subqueries cost visits that grow with the square
of the depth while allocations stay inside the bound.

## Decision

1. **The shared IR expression walker counts the nodes it visits**, in one
   process-wide counter, behind the non-default `fuzz-counters` Cargo
   feature of `relate-ir`, forwarded by `relate`. Without the feature the
   counter does not exist and the walker is unchanged: no shipped build and
   no default test build carries it.
2. **The oracle adds a second bound.** Under the feature, planning a
   statement with `EXPLAIN` may visit at most 40 nodes per byte of text plus
   2,000. The generated corpus peaks at under 4 visits per byte above the
   fixed part, so the bound leaves an order of magnitude. A statement over
   the allocation bound is reported as that first; one over the walk bound
   alone is reported as an over-walk finding.
3. **A nesting canary pins the growth shape.** Bare nested existence
   subqueries at depths 8, 16 and 32 must not grow faster than quadratically.
   The measured growth today is quadratic (a nested body's names are
   re-collected at every level), tracked as a planner defect; the bound
   tightens to linear when it is fixed.
4. **Where it runs.** The feature builds a second copy of the engine, so the
   per-PR smoke stays without it. The nightly lane runs with it.

## Consequences

- A repeated walk that allocates nothing now fails the nightly with the
  statement in hand; the allocation oracle is unchanged and still gates.
- The counter is an atomic add per visited expression in feature builds
  only; the engine's default build is byte-for-byte unaffected.
- The counter sees the shared walker, not every traversal in the planner. A
  pass with its own recursion is outside it until it adopts the walker.
- Not covered yet: seeding the corpus from the conformance suite and
  shrinking a finding automatically.
