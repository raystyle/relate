---
type: adr
area: infra
claim: 7fc7bce3ff741cecad49cc57c7c19eb7638beac9
date: 2026-12-05
deciders: the maintainers
name: 0785-nuget-publishes-inline-in-the-release-workflow
status: accepted
tags:
  - ci
  - dotnet
  - release
title: NuGet publishes inline in the release workflow
REFERENCES:
  - "[[adr/0652-publish-the-dotnet-client-to-nuget-via-trusted-publishing]]"
  - "[[adr/0710-pypi-publishes-inline-in-the-release-workflow]]"
---

# 0785. NuGet publishes inline in the release workflow

## Context

[ADR-0652](./0652-publish-the-dotnet-client-to-nuget-via-trusted-publishing.md)
made the NuGet publish a leg of `publish-registries.yml` and, in its
decision 4, a direct dispatch only: the registered policy names that
workflow file, while a chained call from `release.yml` presents
`release.yml`'s identity. The result is a second, remembered manual step
on every release. The 1.5.0 package stayed off nuget.org after its release
until a user asked for it, and the first dispatch also exposed a defect in
the leg: the `.nupkg` push already uploads its sibling symbols package, so
the explicit second push failed with a conflict while the first was pending
validation.

[ADR-0710](./0710-pypi-publishes-inline-in-the-release-workflow.md) solved
the same identity mismatch for PyPI by hoisting the leg into the release
workflow. nuget.org, unlike PyPI, accepts any workflow a policy names, and
a repository can hold more than one policy.

## Decision

**The NuGet publish is a first-class job in `release.yml`
(`publish-nuget`), gated like `publish-pypi`.**

Same steps as the registry workflow's leg, hoisted: download the release's
package and symbols package, check the set and that the version equals the
tag, verify both files against the release run's build attestation,
exchange the OIDC token for a short-lived key, push. It runs on
`!offline && registries` in the `release` environment. A second
trusted-publishing policy on nuget.org names `release.yml`; the existing
policy on `publish-registries.yml` stays, so the direct dispatch remains the
recovery and backfill arm for tags this run did not publish.

**The package and its symbols package are pushed explicitly, once each.**
The `.nupkg` push passes `--no-symbols` and the `.snupkg` follows, in both
workflows, so the symbols package goes up exactly once.

## Alternatives considered

- **Repoint the one policy at `release.yml`.** Rejected: the dispatch arm
  stops working, and a recovery path that only works from a release run is
  no recovery path.
- **Keep dispatch only.** Rejected: ADR-0710's reasoning applies; a manual
  step that every cut must remember is a step that gets forgotten.

## Consequences

- A release cut with `registries=true` publishes `Relate.Net` from its own
  run. Until the second policy exists on nuget.org (one-time, outside this
  repository), the job fails closed at the token exchange.
- The leg's steps now exist in two workflows, the duplication ADR-0710
  accepted for the same reason.
- `docs/PUBLISHING.md` records both policies and the recovery arm.
