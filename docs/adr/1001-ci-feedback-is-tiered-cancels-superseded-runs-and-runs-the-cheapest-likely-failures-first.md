---
type: adr
area: infra
claim: bdef03f594c6e3a3adec4ade9fff436020f82d3a
date: 2026-12-21
deciders: the maintainers
name: 1001-ci-feedback-is-tiered-cancels-superseded-runs-and-runs-the-cheapest-likely-failures-first
status: proposed
tags:
  - ci
  - verification
title: CI feedback is tiered, cancels superseded runs, and runs the cheapest likely failures first
---

# ADR-1001: CI feedback is tiered, cancels superseded runs, and runs the cheapest likely failures first

## Context

The repository's CI grew gate by gate. The draft and ready flow is described in `AGENTS.md` and `docs/testing/pr-checks.md`, and ADR-0976 fixes the one aggregate `CI gate` check, but nothing records the principles that decide where a new check runs, what it may cancel, or how long a contributor waits for a first answer. Without them each new job is argued from scratch, and the wait for a first signal on a draft has crept up as jobs crossed into the draft tier.

## Decision

1. **Three passes.** (a) Local gates before the first push: `make verify-local` and the local review round. (b) The draft fast gate, which includes the review round. (c) Heavy CI, integration and the full matrix, only after the pull request is marked ready. Heavy work never starts when a pull request opens. A check belongs to the earliest pass in which it is cheap enough and likely enough to fail; a pass catches what the earlier one should have, and a failure first seen in a later pass that an earlier pass covers is an escape, to be counted and tightened.

2. **Superseded runs are cancelled, on every ref including `main`.** A push supersedes its predecessors; on `main` each push is a squash that contains the earlier ones, so finishing a run on a superseded commit spends compute the tip's run repeats. A cancelled run is "superseded", never "red" and never "no verdict". The coverage of a `main` commit is the first completed run at or after it, which contains it; the questions are whether that run passed and how long after the merge it finished.

3. **Per-pull-request stages are derived, not recorded.** GitHub has two pull request states, draft and ready. The stages a change passes through (opened, fast gate green, marked ready, full matrix green, reviews done, merged) are read from check runs and the timeline events. No label or state is added to track them.

4. **Order by cheapness and likelihood of failure.** Within a pass, the fastest checks and those most likely to fail start and report first, and a failure of a high-yield check may end the pass early when that saves runner time without hiding information the contributor needs. The order adapts to recent failures at three levels: the job (a recency-weighted failure rate per check), the test (recently failed tests first within a suite), and the pull request itself (what failed on its previous push runs first on its next). How the order is computed and applied is deferred to a later decision.

5. **A draft time-to-first-signal budget of about five minutes.** A job that joins the draft tier states in its pull request its effect on the draft critical path (the same spirit as the per-pull-request lane rule: what it measures, why it belongs in this pass, its wall-clock budget, and the measured first run). A job that adds more than two minutes to the critical path is moved to a later pass, filtered by path, made faster, or made non-blocking for the first signal. The measures for this budget, and the fixes for the draft pass as it stands, are deferred to the study that precedes them.

## Consequences

- A new check has a stated home and a stated cost to the first signal; a review can ask the question instead of inventing it.
- Main CI cost stays at one run per tip, not one per push; main's own verdict can lag the merge by the length of a run or a chain of cancelled ones, which the process metrics report.
- Escapes between passes become a measured list, which is where a pass is tightened.
- Decision 4's mechanism (how an adaptive order is consumed by a static workflow graph, and by the test runner) and decision 5's remedies need their own records; this ADR fixes the principles, not the implementation.

## Alternatives

Running the full matrix on every push: simpler to explain, and several times the cost for answers a ready flip gives later. Verifying every `main` push to a verdict: coverage of each commit at about 2.4 times the cost of main CI; the tip's run already contains the earlier commits. A fixed check order: easier to build, but the best order moves with what has been failing.
