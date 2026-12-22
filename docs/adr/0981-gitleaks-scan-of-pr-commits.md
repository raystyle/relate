---
type: adr
area: infra
claim: 3d634fff014972658c35d25b0bbc49756485f794
date: 2026-12-21
deciders: the maintainers
name: 0981-gitleaks-scan-of-pr-commits
status: accepted
tags:
  - ci
  - security
  - secrets
title: A pull request's own commits are scanned for secrets with a pinned gitleaks
REFERENCES:
  - "[[adr/0977-gate-weakening-diff-report-is-advisory]]"
---

# ADR-0981: A pull request's own commits are scanned for secrets with a pinned gitleaks

## Context

A secret committed to a public repository is compromised the moment it is
pushed, whatever a later commit does. Review catches it only if the reviewer
reads the line. A one-off gitleaks 8.30.1 scan of the full history (2714
commits, seven seconds) found 13 matches, none a secret: ten `curl -u user:pass`
documentation examples against a local server, a test constant that spells
SECRET, a public signature, and an API version string. So the tool runs
cleanly on this repository once those are named.

## Decision

Every pull request runs `scripts/gitleaks-scan.sh <base> <head>`
(`.github/workflows/gitleaks.yml`): gitleaks scans the commits the PR adds,
with the repository's `.gitleaks.toml` (the default ruleset plus allowlists
for the known false positives, each scoped to a rule and a path or a value),
read from the base commit so a PR cannot allowlist its own finding (a base without
the file, the PR that introduces it, uses its own copy),
and prints findings redacted, so the value never reaches the log. A finding
fails the check.

The scan is the PR's own commits, not the history: it is deterministic (the
same range gives the same answer, with no dependence on the network or an
advisory feed that moves), and it takes about ten seconds. The whole history
is scanned with `scripts/gitleaks-scan.sh --full` when someone wants it; the
full scan is clean against the committed config.

gitleaks is installed from its GitHub release by `scripts/install-gitleaks.sh`
through the repository's authenticated download helper, with a SHA-256 pinned
per platform in the script; a tarball whose digest differs is refused.
Bumping the version means recomputing the digests.

An allowlist entry is added only for a verified false positive, with a
description, and never for a value that is, or was, a real credential: that
one is rotated.

## Consequences

- A token-shaped value in a PR fails the PR that adds it, with the file and
  rule named and the value withheld.
- A real credential found after a push still needs rotation; the scan
  shortens the window, it does not remove the need.
- A new documentation example that trips a default rule needs an allowlist
  line or a placeholder spelled so it does not match.
