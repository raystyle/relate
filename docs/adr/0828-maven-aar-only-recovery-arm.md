---
type: adr
area: infra
claim: a1991f59acb58eae0b618a0b6a0a9bc55d4154ed
date: 2026-12-08
deciders: the maintainers
name: 0828-maven-aar-only-recovery-arm
status: accepted
tags:
  - release
  - ci
  - distribution
title: An AAR-only Central recovery dispatch, run by the dispatching commit's publisher
REFERENCES:
  - "[[adr/0750-android-aar-artifact]]"
  - "[[adr/0704-maven-central-publishes-with-every-release]]"
  - "[[adr/0630-maven-central-automatic-publish]]"
---

# ADR-0828: An AAR-only Central recovery dispatch, run by the dispatching commit's publisher

## Context

The v1.6.0 cut lost the Android AAR while everything else landed. The
release's Maven job deploys the jars first and publishes the AAR second
([ADR-0750](./0750-android-aar-artifact.md)): the jars' deployment was
uploaded and Central auto-published it, then the AAR step died on a
publisher bug — the run concluded `failure` with the jars already live
on Central, six minutes before the Portal finished publishing them.

Both recovery routes were dead ends:

- A plain re-dispatch re-runs `deploy` for a version Central already
  carries: the Portal's validation fails **after** minting a deployment
  record — the debris class [ADR-0704](./0704-maven-central-publishes-with-every-release.md)
  was written to stop — and the job dies before the AAR step.
- The Maven job checks out the **tag's** tree
  ([ADR-0704](./0704-maven-central-publishes-with-every-release.md): the
  published version is the tag's pom), so it re-ran the publisher script
  **frozen in the v1.6.0 tag** — the exact bug the fix on `main` had
  just repaired. No dispatch of any shape could run the fixed publisher
  against the tag's project.

ADR-0750's job comment already promised the arm that would have
recovered this — "recover an AAR-only failure with a dispatch that
skips them" — but no such dispatch input existed.

## Decision

**`publish-registries.yml` grows a `maven-aar-only` dispatch input, and
the Maven job's publisher scripts come from the dispatching commit, not
the tag.**

- `maven-aar-only=true` (with `maven=true`) builds and signs the Java
  client (`mvn verify -Pcentral-publish` — the dry run's own goal set:
  classes, sources and javadoc, GPG-signed, no upload) and then runs the
  AAR's assemble and publish for real. The jars' `deploy` is skipped:
  a version Central already carries cannot be re-published anyway, and
  skipping it neither mints a dead deployment nor kills the job before
  the AAR.
- The job's checkout stays the tag's tree — [ADR-0704](./0704-maven-central-publishes-with-every-release.md)'s
  guarantee is untouched: the pom, the version, the published project
  are the tag's. A second, sparse checkout of `scripts/` from
  `github.sha` is overlaid onto it: the publisher is tooling, and
  tooling follows the dispatch — a bug fixed on `main` must reach the
  re-publish of an older tag whose own tree froze it.

## Consequences

- An AAR-only gap is one dispatch: `maven=true maven-aar-only=true`
  against the tag. The dry-run arm is unchanged (`verify` + AAR
  dry-run publish) and still takes `main` wholesale, which the overlay
  makes a no-op there.
- A publisher fix no longer needs a new release tag to take effect on
  Central recovery paths; the dispatch sha is reviewed by the same CI
  that reviews every other push to `main`.
- The AAR upload itself is not idempotent — a `maven-aar-only` dispatch
  for a tag whose AAR already exists fails the Portal's validation.
  That is a deliberate non-goal: the operator dispatching an AAR-only
  recovery knows which artifact is missing; a silent skip would hide a
  wrong-tree mistake.
- docs/PUBLISHING.md's Maven Central section documents the arm beside
  the plain recovery dispatch.

## Alternatives considered

- **Probe Central and auto-skip the deploy when the version exists.**
  Rejected: it makes the dispatch's behavior depend on registry state
  the operator already knows, and it can silently skip a deploy whose
  absence the operator did not expect (a tag whose jars were *never*
  published, misdiagnosed as an AAR-only gap, would then ship an AAR
  with no jars). The explicit input says what the operator means.
- **Publish the AAR before the jars in the job order.** Rejected: it
  moves the risk instead of removing it — an AAR failure would then
  kill the job before the jars' deploy, and the release would lose the
  jars to save the recovery path.
- **Re-tag or move the tag to a fixed tree.** Forbidden outright:
  pushed tags are never deleted or reused (RELEASING.md, "Failure
  recovery").
