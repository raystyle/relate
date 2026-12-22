---
type: adr
area: infra
claim: f122d4637891175bb7a189c4924ddb7bec527e32
date: 2026-12-21
deciders: Relate maintainers
name: 0992-deterministic-hash-measurement-feature
status: accepted
tags:
  - testing
  - performance
  - ci
title: A build feature fixes the hash seed so planning cost and instruction counts can be asserted exactly
REFERENCES:
  - "[[adr/0071-ci-owned-loadtest-freeze-fingerprint]]"
  - "[[adr/0245-query-latency-baseline-environment-and-gate]]"
  - "[[adr/0355-fxhash-core-maps-and-interned-domain-reads]]"
  - "[[adr/0966-crash-persistence-model]]"
  - "[[adr/0978-deterministic-planning-work-fuzzing]]"
---

# 0992: A build feature fixes the hash seed so planning cost and instruction counts can be asserted exactly

## Context

A performance gate can block a change only if it measures something that
does not move between runs of the same code. Wall-clock latency moves with
the runner, so [ADR-0245](./0245-query-latency-baseline-environment-and-gate.md)
bands it and keeps an A/B on the same machine beside it. Counts of work are
different: allocations, allocated bytes, rows touched, fsyncs and
instructions do not depend on how fast the CPU is.

A first measurement (one worker, a pinned 20,000-node graph, three queries,
three repetitions after a warm-up, ten runs each, on Linux and macOS):

- **Allocation count and bytes of query execution are identical in all ten
  runs** on each platform. The platforms differ from each other by a few
  allocations, so baselines are per operating system and architecture. With
  the default worker count the count moves by a few allocations against one
  worker, so the regime pins one.
- **Allocation counts of planning are not exact.** The planning-work fuzzer
  ([ADR-0978](./0978-deterministic-planning-work-fuzzing.md)) sums over
  20,003 planned statements and sees up to 0.03% movement between processes:
  about a seventh of the statements differ by two allocations, one process
  differs from the rest consistently, and the plans themselves are identical.
  Fixing the executor's shared hash state alone did not remove it.
- **Instruction counts are not exact.** Under a counting emulator the
  spread is 0.0013% to 0.1% with address randomisation on, and about seven
  times less (still not zero) with it off.

Two sources are known and one is suspected: tables keyed by the standard
library's randomly seeded hasher, whose iteration order changes the order of
rewrites; tables keyed by addresses
([ADR-0355](./0355-fxhash-core-maps-and-interned-domain-reads.md)), whose
collisions change with the address layout; and one-time lazy initialisation
charged to the first measured input.

## Decision

1. **One build feature, `deterministic-hash`, in the core crate**, off by
   default and off in every shipped bundle. It selects one hasher type and
   one alias family for the maps and sets of the planning crates. Off, the
   aliases are today's types and the generated code is unchanged. On, the
   hasher has fixed keys.
2. **Never a runtime switch.** No environment variable, option or flag
   selects a fixed seed: a fixed seed in a running server lets a client
   choose colliding keys. The feature is enabled only by the test crates and
   the measurement lane, and the package check fails if any shipped bundle
   or default feature pulls it in.
3. **Address keys become ordinal keys under the feature**, so a collision
   pattern no longer depends on where the allocator placed an object.
4. **What becomes exact, and what is claimed only after proof.**
   - Exact today, no feature needed: allocation count and bytes of query
     execution, rows touched (`db_hits`), and the counted storage calls of
     the crash model ([ADR-0966](./0966-crash-persistence-model.md)).
   - Exact with the feature, after the proof below: allocation count and
     bytes of planning, and instruction counts.
   - Instruction counts stay banded (0.5%) until the proof passes for them;
     a residue left by the seam is named, measured, and either removed or
     recorded as the reason the metric stays banded.
5. **The proof, before any gate relies on it.** The measurement is repeated
   ten times in the pinned regime (one worker, fixed generator seeds, the
   pinned fixtures, one untimed warm-up, address randomisation off for the
   emulator runs) on Linux and on macOS, for the planning fuzzer's
   per-statement allocation vector and for the instruction counts of the
   thirty-query suite. Pass means ten identical vectors and ten identical
   totals per platform; the table of runs goes in the pull request that
   enables a gate. A metric that fails is not gated exactly, and the lane
   that measures it runs nightly with the reason beside it.
6. **How it gates.** Exact metrics have a threshold of zero in both
   directions: a rise fails, and a drop also fails until the baseline is
   re-frozen, so a later regression cannot hide inside old headroom. A
   deliberate increase takes a label and a paragraph in the pull request
   body naming the metric, the delta and the reason.
   **An improvement fails the gate until the baseline is re-frozen, and the
   re-freeze rides the improving pull request.** The author dispatches the
   freeze workflow of
   [ADR-0071](./0071-ci-owned-loadtest-freeze-fingerprint.md) against the
   pull request's head; it measures on the CI runner class and commits the
   new baseline file to the pull request's branch, so the change and its
   baseline merge together in one squashed commit. No separate baseline pull
   request and no wait for a maintainer.
   - **Improvement only.** The author-dispatched freeze refuses unless no
     metric in the new baseline is worse than the one on the base branch; a
     single regressed metric fails the run and commits nothing. Otherwise
     any regressing pull request could re-freeze itself past the gate.
   - **A regression needs a human.** An approved increase (the label and
     body paragraph above) is a maintainer-only path: the label is
     protected, or the freeze runs in an environment that requires a
     maintainer's approval, and the approval is recorded on the pull
     request. The author alone cannot dispatch it.
   - **Trust.** Committing to the branch needs `contents: write`, so the
     workflow never runs for a fork's pull request and runs the base
     branch's copy of the measuring code, never the pull request's own (the
     base-copy rule of the other pull-request-triggered gates).
   - Taking a pull request head as input is new work in the first slice
     (the loadtest freeze opens its own pull request today); no gate is
     enabled before it. Baselines are one per operating system and
     architecture, never frozen from a developer machine.
7. **It gates engine changes alongside the latency A/B, not instead of it.**
   Counts see more work and see it exactly, but not lock contention, cache
   behaviour or a slower instruction mix, so the wall-clock comparison on
   the same machine stays for changes to engine hot paths. Wall-clock lanes
   move to the nightly only when an exact metric covers the same shape.
8. **Order of work.** Accepted before any code. The table sweep follows in
   slices behind the feature, each proving its crate on the vector above;
   the first covers the planning crates with the most tables and measures
   whether the residue is gone, which decides if the rest is worth it.

## Alternatives considered

- **Band the metric (about 1%).** Cheap and enough to catch a real
  regression. Rejected as the end state, kept as the fallback for any
  metric that fails the proof: a band hides a small, steady regression and
  the ratchet cannot be two-sided.
- **Pin only the executor's shared hash state** (measured: no change), or **a runtime seed option** (decision 2).
- **Run the previous and the changed build in one job and diff.** No
  committed baseline, but twice the build and run time per change, and no
  history to ratchet against.

## Consequences

- Planning cost becomes a number a change can be held to, which the
  fuzzer's one-percent band cannot do.
- A second hasher configuration exists in the planning crates and is built
  in CI; code that depends on iteration order shows up as a test failure
  under the feature, which is a useful side effect and a cost.
- The decision is a bet on one measurement: if the proof fails for
  instructions, only the planning-allocation half pays off, and the ADR
  says so.
