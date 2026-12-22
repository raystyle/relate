---
type: adr
area: infra
claim: 37af113e2714d2f9580c5dcbebcb791e298b663e
date: 2026-12-21
deciders: the maintainers
name: 0980-zizmor-baseline-ratchet-for-workflow-files
status: accepted
tags:
  - ci
  - github-actions
  - security
title: Workflow files are held to a zizmor baseline that only shrinks
REFERENCES:
  - "[[adr/0977-gate-weakening-diff-report-is-advisory]]"
---

# ADR-0980: Workflow files are held to a zizmor baseline that only shrinks

## Context

The workflows and composite actions under `.github/` are code that runs with
repository tokens, and a pull request can edit them. zizmor (a static
analyzer for GitHub Actions) finds the recurring mistakes: a PR-controlled
value interpolated into a shell script, a checkout that leaves its token in
`.git/config`, an unpinned container image. A one-off run against `main`
found 226 findings offline, most informational (a local action named by
repository path, a checkout that keeps its token in a job that never uses
it), a few real. Fixing every one before any gate exists is not realistic,
and without a gate the count only grows.

## Decision

A pull request that touches `.github/**` runs `scripts/zizmor_ratchet.py check`
(`.github/workflows/zizmor.yml`). It runs zizmor 1.33.1 in offline mode, reduces
each finding to its audit, file and route inside the file (job and step
position, no line number), and compares the counts with
`.github/zizmor-baseline.json`. It fails when any identity occurs more often
than the baseline allows. A finding the tree no longer has is printed as
resolved and does not fail; `scripts/zizmor_ratchet.py update` rewrites the
baseline so the gain is held.

Offline only: the online audits (an action pinned to a commit not on any
branch, a version comment that disagrees with its pin, known-vulnerable
actions) depend on the network and on upstream branches that move with no
change here, so a run could go red on an untouched pull request. They stay a
manual or scheduled check.

Accepted in the baseline, each for a stated reason: a job that tests a current
Fedora keeps `fedora:latest` (the job's purpose; a pin would change what it
tests); the findings in jobs that need the checkout token stay (they push,
fetch or call the API); the remainder are informational audits whose fix is a
repository-wide change tracked separately.

The zizmor version is pinned in the workflow, and bumping it comes with a
regenerated baseline, because a new version can add audits.

## Consequences

- A new workflow weakness of a kind zizmor knows fails the pull request that
  adds it, in about a second, with no build.
- A deliberate acceptance is a visible baseline diff with a reason in the
  pull request, not a silent default.
- The baseline is route-keyed: reordering the steps of an accepted finding's
  job moves its identity and reads as one new and one resolved finding.
  That is a prompt to update the baseline, not a defect.
- Findings in a file outside `.github/` are out of scope.

Later references: the ratchet does not count a `self-repository` finding on a
`./.github/actions/*` local action. The audit asks for `$/` instead of `./`;
a local action is checked out at the commit that runs it, and the repository
requires every Rust-compiling job to use `./.github/actions/setup-rust-ci`, so
counting each new use would turn every such job red by construction. A
reusable workflow reference (`./.github/workflows/*`) is still counted.
The 53 baseline entries this covers were removed.
