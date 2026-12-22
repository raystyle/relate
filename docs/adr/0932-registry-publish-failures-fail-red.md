---
type: adr
area: infra
claim: 22e48b1d41247590395031499114b55a4067bf5a
date: 2026-12-16
deciders: the maintainers
name: 0932-registry-publish-failures-fail-red
status: accepted
tags:
  - ci
  - distribution
  - release
title: Registry-publish failures fail red without blocking downstream release jobs
REFERENCES:
  - "[[adr/0560-crates-io-and-pypi-distribution]]"
  - "[[adr/0630-maven-central-automatic-publish]]"
  - "[[adr/0704-maven-central-publishes-with-every-release]]"
  - "[[adr/0828-maven-aar-only-recovery-arm]]"
SUPERSEDES:
  - "[[adr/0827-registry-publish-failures-never-fail-the-release]]"
---

# ADR-0932: Registry-publish failures fail red without blocking downstream release jobs

## Context

[ADR-0827](./0827-registry-publish-failures-never-fail-the-release.md) added a
`blocking` input (`default: true`) to `publish-registries.yml` and passed
`blocking: false` from `release.yml`, setting `continue-on-error` on every
registry-touching publish step (and inline on `publish-pypi` and
`publish-nuget` in `release.yml`). The intent was to avoid marking the
release workflow run red when a registry publish failed after the GitHub
release had already landed.

In practice, turning failed publish steps orange while reporting the job and
release run green hides broken registry publishes: the v1.7.0 release
workflow reported green while the `crates.io` publish step exited 1 midway
through the workspace closure. A green release run looks complete at a glance
and makes missed publishes easy to overlook.

Meanwhile, every registry-publish job in `release.yml`
(`publish-registries`, `publish-pypi`, `publish-nuget`,
`publish-maven-central`) is already a leaf job: `release-notes`,
`publish-releases-json`, `self-update-smoke`, `publish-image`, and
`slack-announce` have no `needs:` edge on any registry-publish job. Letting
registry-publish jobs fail red already blocks nothing downstream.

## Decision

**Revert [ADR-0827](./0827-registry-publish-failures-never-fail-the-release.md):
every registry-publish step fails red on error on both the chained release
path and direct dispatches, and all registry-publish jobs stay leaf jobs in
`release.yml` so nothing downstream is blocked.**

Specifically:

- Remove the `blocking` input from both `workflow_call` and
  `workflow_dispatch` in `.github/workflows/publish-registries.yml`, along
  with every step-level `continue-on-error: ${{ !inputs.blocking }}`.
- Remove `blocking: false` from `publish-registries` and
  `publish-maven-central` and remove `continue-on-error: true` from the
  inline `publish-pypi` and `publish-nuget` publish steps in
  `.github/workflows/release.yml`.
- Keep all four registry-publish jobs as leaf jobs in `release.yml` — no
  downstream job depends on them, so a registry outage or broken package
  never blocks release notes, `releases.json`, server image publishing,
  self-update smokes, or release announcements, while the red job and run
  immediately surface which registry failed.
- Document recovery in `RELEASING.md`: re-dispatch `publish-registries.yml`
  against the existing tag for the failed registry (or the AAR-only arm of
  [ADR-0828](./0828-maven-aar-only-recovery-arm.md) for Maven Central
  AAR-only recovery).

## Alternatives considered

- **Keep [ADR-0827](./0827-registry-publish-failures-never-fail-the-release.md)'s
  orange-step, green-run behavior.** Rejected: a green release run obscures
  failed registry publishes in GitHub's run list and notifications, as seen
  in v1.7.0 when `crates.io` failed silently under a green run.
- **Dispatch registry publishing in a separate workflow run.** Rejected:
  adds extra workflow coordination and splits release provenance across runs
  when keeping the publish jobs as red-failing leaves in `release.yml`
  already isolates downstream release steps without hiding failures.

## Consequences

- Any failed registry publish (PyPI, npm, crates.io, NuGet, Maven Central,
  Chocolatey) fails its job and marks the release run red, making missing
  registry artifacts immediately visible.
- Downstream release jobs (`release-notes`, `publish-releases-json`,
  `self-update-smoke`, `publish-image`, `slack-announce`) remain unblocked
  because none depend on any registry-publish job.
- `publish-registries.yml` loses the `blocking` input on both triggers; all
  dispatches and chained calls share one fail-red behavior.
- Recovery remains a `publish-registries.yml` dispatch against the existing
  tag ([ADR-0560](./0560-crates-io-and-pypi-distribution.md),
  [ADR-0828](./0828-maven-aar-only-recovery-arm.md)).
