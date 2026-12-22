---
type: adr
area: engine
claim: 6d78bcabb52f33a18fa4a43acbb63f81d4d29611
date: 2026-12-21
deciders: Relate maintainers
name: 0978-deterministic-planning-work-fuzzing
status: accepted
tags:
  - testing
  - fuzzing
  - ci
title: A statement's front-end work is bounded by an allocation count per byte, checked by seeded fuzzing
REFERENCES:
  - "[[adr/0268-proptest-property-testing]]"
  - "[[adr/0962-metamorphic-nightly-lane]]"
---

# 0978: A statement's front-end work is bounded by an allocation count per byte, checked by seeded fuzzing

## Context

A statement's front-end work (parse, lower, bind, plan) must grow with its
text. A depth cap on nesting does not guarantee that: a few hundred bytes of
nested existence, count and collect subqueries stayed under the cap and cost
seconds to plan, because each level walked the level below it twice. The
plan that came out was linear in size, so a check on the plan found nothing.
Nothing generated statements to look for the class: the existing fuzz target
decodes parameters only, and the property suites ([ADR-0268](./0268-proptest-property-testing.md))
sit in storage and the executor.

## Decision

1. **The oracle is an allocation count.** Planning a statement with `EXPLAIN`
   (no execution) may make at most 200 allocations per byte of statement text
   plus a fixed 50,000. Allocations are counted with the workspace's counting
   allocator around that one call, after a warm-up, at one query thread, so
   the figure is exact and repeats between runs. A panic, or an engine error
   that is not typed, also fails; a typed error is a pass. The bound
   complements the nesting cap and does not replace it.
2. **Why not the alternatives.** Wall-clock time depends on the runner and
   cannot gate. Plan size is blind to a walk that repeats work and leaves a
   small plan. An allocation count needs no instrumentation in the planner
   and follows the work done.
3. **The bound is calibrated, not guessed.** Over some 320,000 generated
   statements the 99.9th percentile was 14 allocations per byte; the
   pathological statements sat between 1,100 and 167,000. The chosen bound
   leaves more than an order of magnitude on each side.
4. **Generation is structure-aware and seeded.** A grammar produces the
   productions that nest (subqueries over match, with, return, union and call
   bodies, case, comprehensions, map and list literals, long pattern chains)
   under a per-statement production budget; dense inputs favour nesting, which
   is what reaches depth. An input is a pure function of its seed and index,
   so a finding replays from the pair alone.
5. **Findings become replay rows.** A failing statement is written to the
   replay corpus and runs under the same oracle on every change. A row for a
   defect not yet fixed is listed as an expected failure; the replay then
   fails when the defect stops reproducing, so whichever of the fix and the
   row lands second only deletes the entry.
6. **Two lanes.** Every change runs a fixed-seed smoke of fixed size inside
   the test suite, and prints a digest (inputs, allocation total, verdict
   hash) that two runs of one build must repeat. A nightly workflow, in the
   shape of the metamorphic lane
   ([ADR-0962](./0962-metamorphic-nightly-lane.md)), runs one rotating seed
   for a time box and fails on the first finding with its seed, index and
   text; it files nothing, and a person triages the log.

## Consequences

- A planning defect of this class fails a test with the statement in hand,
  whatever its nesting depth, without a benchmark.
- The smoke is deterministic, so it may gate; the nightly explores and may
  not.
- The bound is a ratio over text length. A construct that legitimately costs
  more per byte shows as a finding and is answered by a fix or by a stated
  change to the bound in a later ADR.
- Allocation count follows work that allocates. A walk that repeats work
  without allocating (a bare nesting of subqueries that mention no
  variable) costs time and leaves the count flat, so it is outside this
  oracle; a work counter on the walk, as unit tests can hold, covers it.
- Not covered yet: shrinking a finding automatically, seeding from the
  conformance corpus, and a lowering-only or bounded-execution oracle.
