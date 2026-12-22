---
type: adr
claim: 39b434411cbd69aaecd08875ec1ac3d928a3abe9
area: infra
date: 2026-12-21
deciders: Relate maintainers
name: 1006-the-perf-det-re-freeze-reads-the-pull-requests-own-counts-and-runs-none-of-its-code
status: proposed
tags:
  - testing
  - ci
  - security
title: The perf-det re-freeze reads the pull request's own counts and runs none of its code
REFERENCES:
  - "[[adr/0992-deterministic-hash-measurement-feature]]"
  - "[[adr/0071-ci-owned-loadtest-freeze-fingerprint]]"
---

# 1006: The perf-det re-freeze reads the pull request's own counts and runs none of its code

## Context

ADR-0992 decision 6 has the author dispatch a freeze workflow that measures
the pull request's head and commits the new baseline to the pull request's
branch, and it runs the base branch's copy of the measuring code. Building
that, a dispatch workflow checked out the head, built it and ran it with a
write-capable token available to a later job.

Code scanning refuses that shape. A `workflow_dispatch` workflow that checks
out a pull request's head and then runs any step is reported as cache
poisoning in the default branch's context, whatever the job caches. Four
successive reductions left the report in place: a restore-only data-set
cache, no cache action in the job, the base checkout pinned to a verified
commit SHA, and no composite action from the pull request. The rule does not
look at what the job caches; it looks at an untrusted checkout followed by
execution in a privileged trigger. It cannot be made quiet without removing
the checkout, and a dismissal would hide a real class of mistakes.

## Decision

1. **No pull-request code runs in the dispatch workflow.** It checks out the
   default branch only, and executes only that branch's scripts.
2. **The counts come from the pull request's own run.** The pull request's
   `perf-det` job (a `pull_request` run, with no default-branch cache
   write and no write token) already uploads the counts of the head as an
   artifact. The dispatch plan step resolves the pull request, requires it
   to be from this repository (never a fork), requires the head to be a
   full 40-hex SHA, and takes the newest successful `perf-det` run for that
   exact commit. No such run means refuse and say which check to wait for.
3. **The same checks as before, on that file.** The default branch's compare
   script runs improvement-only against the committed baseline (a regression
   needs the maintainer environment, as ADR-0992 says), the file's SHA-256
   travels as a job output, and the one job with `contents: write` verifies
   it, checks out the branch, writes the one file and pushes. It builds and
   runs nothing.
4. **Why a forged artifact cannot loosen the gate.** A pull request author
   controls the artifact their own run produces. The improvement-only check
   admits only counts that are equal or lower than the baseline, so a forged
   file can only lower the baseline, never raise it. The gate that later
   reads the baseline re-measures the head on the CI runner: a forged lower
   count makes the honest measurement exceed it, so the forging pull request
   fails its own gate, and every later honest pull request fails too until
   the baseline is repaired. That is loud and visible in review, not a
   silent loosening. The baseline file is also a normal file in the diff,
   read by the reviewer like any other.
5. **What stays as in ADR-0992.** Exact thresholds of zero, improvement-only
   for the author path, the label and body paragraph plus a maintainer
   environment for an approved regression, one squashed commit carrying the
   change and its baseline, one baseline per operating system and
   architecture, never frozen from a developer machine. Only the trust
   sentence of its decision 6 changes: the workflow does not run the base
   branch's measuring code; it runs none of the pull request's and reads the
   pull request's own counts.

## Options considered

- **A. Read the pull request's artifact (recommended).** Above. Removes the
  alert class at the root; costs one dependency, a successful `perf-det`
  run on the head.
- **B. Keep measuring in the dispatch job and dismiss the alert.** Works
  today, but the dismissal sits on a pattern that would also hide a real
  cache write added later. Rejected.
- **C. Measure in a `pull_request` workflow and commit from a second,
  `workflow_run`-triggered workflow.** Same trust shape as A with an extra
  workflow and a delayed commit. Rejected as more machinery for no gain.
- **D. No automatic re-freeze; a maintainer commits the baseline.** The
  fallback while this is unaccepted: nothing in the gate changes, only who
  writes the file. Kept as the interim.

## Consequences

- **No breaking change** to any public surface; CI only.
- The implementation lands after acceptance, with a Later-references note
  on ADR-0992 and the workflow, a script test for the run selection, and the
  forged-artifact case as a test of the improvement-only check.
- The author must wait for the pull request's `perf-det` check on the exact
  head before dispatching; a new push needs a new run. A re-freeze commit
  does not start the pull request's checks (a push by the workflow token),
  so the summary tells the author to re-run them, as before.
- A repository with no `perf-det` run for a path-filtered change (the
  workflow runs only when files that can move a count change) cannot be
  re-frozen: there is nothing to improve.
