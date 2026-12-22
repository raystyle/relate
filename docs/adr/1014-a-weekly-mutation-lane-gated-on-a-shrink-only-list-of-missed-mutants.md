---
type: adr
area: infra
claim: ea92264666e1f2e818fcfc54d45dbd33368c1fad
date: 2026-12-22
deciders: the maintainers
name: 1014-a-weekly-mutation-lane-gated-on-a-shrink-only-list-of-missed-mutants
status: proposed
tags:
  - ci
  - testing
  - mutation-testing
title: A weekly mutation lane over the small, high-stakes crates, gated on a shrink-only list of missed mutants
REFERENCES:
  - "[[adr/0477-safe-mode]]"
  - "[[adr/0977-gate-weakening-diff-report-is-advisory]]"
---

# ADR-1014: A weekly mutation lane over the small, high-stakes crates, gated on a shrink-only list of missed mutants

## Context

Line coverage says a line ran, not that a test would notice if it were
wrong. Mutation testing changes the code (a `>` to `>=`, a function body to
`Ok(vec![])`) and asks whether any test fails; a mutant no test kills is a
test gap or an equivalent mutant.

A local pilot ran cargo-mutants 27.1.0 with nextest (`-j 5`, an 80-minute box
per target, on a loaded 10-core machine) over three high-stakes modules:

| Target | Mutants | Run in the box | Caught | Missed | Unviable | Timeout | Wall |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `relate-front` safe-mode validation | 148 | 106 | 66 | 29 | 10 | 1 | 4,802 s |
| `relate-storage` WAL and log codec | 383 | 216 | 158 | 38 | 20 | 0 | 4,802 s |
| `relate-executor` `constraint_keys` | 279 | 65 | 15 | 6 | 1 | 44 | 4,802 s |

Kill rate over viable, completed mutants: safe mode 66 of 95 (69 %), WAL 158
of 196 (81 %). The misses are not noise: the safe-mode unbounded-read
detection arms and the unique-key exemption, the WAL's payload cap boundary,
replay result, checkpoint trigger, segment counters, follow-cursor shrink
test and rotation sync decision each survive a change to their body. Most
are exercised only through the `relate` facade's integration tests, so the
crate's own unit tests do not fail when they change.

Two cost facts shape the lane. The executor is too heavy per mutant for the
box (every mutant relinks a large crate; 36 of its 44 timeouts were the
build timeout under machine load, not test results), so it runs after the
small crates, not with them. And per-mutant cost is a recompile, so a full
run is hours, not minutes.

## Decision

1. **A scheduled lane, not a pull-request gate.** A mutation lane runs
   weekly and on manual dispatch (`background-cadences.yml`), one matrix job
   per target, each with a 90-minute budget (`timeout`, per the repository's
   timebox rule). Starting targets: the `relate-front` safe-mode module and
   the `relate-storage` WAL; the executor's `constraint_keys` joins when a run
   on an idle runner finishes inside its budget.
2. **The red condition is a shrink-only list.** A committed file lists the
   known-missed mutants (file, line, operator). The lane is red when it
   finds a missed mutant that is not on the list. A mutant that is now
   caught must be removed from the list (the list only shrinks; the lane is
   red when a listed mutant is caught, so the list cannot go stale). Nothing
   is added to make the lane pass: a new miss is a test gap to close or an
   equivalent mutant to justify in the list's entry.
3. **Timeouts and unviable mutants are reported, never gating.** A mutant
   that does not build or that exceeds its timeout is counted in the lane's
   summary and does not make it red; a lane that exhausts its budget before
   the last mutant is a red result to investigate (a hang or a wrong-sized
   target), never one to wait out.
4. **An in-diff variant is advisory.** `--in-diff` over a pull request's
   changes to the listed modules may run as an advisory job only if a
   measurement shows it finishes in under ten minutes; until then it does
   not exist. It never gates.
5. **Findings are tickets.** A missed mutant that shows a real test gap is
   filed against the crate's area with its file, line and operator; the
   lane does not write tests itself.

## Consequences

- Test strength of the highest-stakes modules becomes a measured, ratcheted
  number instead of a belief, at a weekly cost of about two runner-hours
  per target, off the pull-request critical path.
- The known-missed list starts as large as the pilot found (67 entries
  between safe mode and the WAL) and shrinks as tests land.
- A change that makes a module slower to mutate (a bigger crate, a slower
  test selection) shows up as a budget overrun, not a silent pass.
- Per-mutant selection of tests is by crate (`-p`, nextest filter); a
  module whose behavior is pinned only by another crate's tests needs that
  crate in its target's test command, which is a property of the target
  definition, recorded with it.

## Alternatives considered

- **Gate every pull request.** Rejected: a full run is hours; an
  `--in-diff` run is unmeasured and may exceed the pull-request budget.
- **A percentage threshold.** Rejected: a rate hides which mutant is new; a
  list names it and cannot drift.
- **Run all crates.** Rejected: cost scales with crate size; the three
  targets cover the modules whose silent failure is a safety or durability
  regression.
