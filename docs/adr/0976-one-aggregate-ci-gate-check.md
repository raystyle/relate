---
type: adr
area: infra
claim: 5b8413f4ce9fa6c8b20bf9d4b015da8d4967d01f
date: 2026-12-21
deciders: the maintainers
name: 0976-one-aggregate-ci-gate-check
status: accepted
tags:
  - ci
  - branch-protection
title: ci.yml reports one aggregate `CI gate` check for a ruleset to require
REFERENCES:
  - "[[adr/0049-in-tree-merged-product-gate]]"
---

# ADR-0976: ci.yml reports one aggregate `CI gate` check for a ruleset to require

## Context

The repository's only ruleset blocks deletion and force-push of `main`;
no status check is required. Requiring the individual jobs of `ci.yml`
does not work as they stand: the heavy jobs are skipped on a draft and on
a doc-only change, and a skipped matrix job never reports its expanded
names (`Test (<os> / <shard>)`), so a ruleset naming them would wait for
a check that never arrives. A path-filtered workflow has the same flaw
(its check stays Expected).

## Decision

`ci.yml` gains one job, `CI gate`, that `needs` every other job of the
workflow (except the manual A/B dispatch lanes), runs `if: always()`, and
fails when any needed job's result is `failure` or `cancelled`. `success`
and `skipped` pass. A job skipped because a dependency failed does not
hide that failure: the dependency is in `needs` too. The verdict is
computed by the workflow's own expressions (`contains(needs.*.result,
'failure')` and `'cancelled'`) in a job with no checkout and no repository
script, so a pull request cannot change it without editing `ci.yml`.
`scripts/tests/test_ci_gate.py` pins the `needs` list against the jobs of
`ci.yml`, and pins that the gate job runs no checkout, so a job added
without being gated or exempted fails the script tests.

A draft's run reports under its own context name, `CI gate (draft)`: its
fast-gate-only green cannot satisfy the required `CI gate` once the PR is
ready, because the `ready_for_review` run reports the real name. A pull
request's change-detection diff must succeed: a failed diff is a failed job,
not an empty change set that skips every lane.

The gate is the single stable name a ruleset can require. Which other
contexts to require alongside it (the spec-harness gate, ADR number
conflicts) and whether to require it at all is the owner's ruleset
decision; this ADR changes no ruleset.

## Consequences

- One required context replaces a list that drifts with every job rename.
- On a draft the gate passes with the heavy jobs skipped; a draft cannot
  merge, and the flip to ready runs the full matrix before the gate is
  meaningful.
- Jobs of other workflows (spec harness, reviews) are not behind the gate;
  they remain separate contexts.
- The verdict lives only in `ci.yml`: a change to it is a visible diff of
  the one file a ruleset protects, as any workflow edit is. Protecting
  that file is the job of a gate-change check and code ownership, not of
  this check.
