---
type: adr
area: infra
claim: ffe9cc11df8af4e2a5d3050021dd180f3dabf78f
date: 2026-12-08
deciders: the maintainers
name: 0827-registry-publish-failures-never-fail-the-release
status: superseded
status_note: by [ADR-0932](./0932-registry-publish-failures-fail-red.md)
tags:
  - release
  - ci
  - distribution
title: A registry-publish failure never fails the release run
REFERENCES:
  - "[[adr/0704-maven-central-publishes-with-every-release]]"
  - "[[adr/0630-maven-central-automatic-publish]]"
  - "[[adr/0560-crates-io-and-pypi-distribution]]"
  - "[[adr/0932-registry-publish-failures-fail-red]]"
---

# ADR-0827: A registry-publish failure never fails the release run

## Context

The release run's registry-publish legs — the always-on Maven Central
call ([ADR-0704](./0704-maven-central-publishes-with-every-release.md))
and the `registries`-gated npm, PyPI and NuGet calls — fail the whole
workflow run when a publish fails. Nothing downstream depends on them:
the tag, the GitHub release and its assets, the advance, the notes
chain, `releases.json`, the smokes, the announcements and the server
image are all independent of the publish jobs. The only effect of a
publish failure on the run is the red conclusion.

The v1.6.0 cut paid for that signal: the Maven leg's AAR bundle step
failed after the jars' deployment was already uploaded, and the run
concluded `failure` with the release fully published — the jars went
live on Central six minutes after the run went red. The red conclusion
also misleads in the other direction: the run says "the release
failed", which it did not.

Registries are append-only and every leg already has a documented
recovery: a `publish-registries.yml` dispatch against the existing tag
([ADR-0560](./0560-crates-io-and-pypi-distribution.md)) re-publishes any
subset, and a registry rejects an already-published version harmlessly.
A publish failure is follow-up work, not a release failure.

## Decision

**A registry-publish failure marks only the registry-touching step
orange and leaves the release run green — and nothing before that step
is ever swallowed: the provenance, CA-compromise, packaging and
credential steps fail red on every path.**

The mechanism follows two constraints:

- A job that calls a reusable workflow (`uses:`) cannot carry
  `continue-on-error` — the illegal key invalidates the whole workflow
  file at dispatch. So the switch lives inside `publish-registries.yml`
  as a `blocking` input, default `true`, declared on both
  `workflow_call` and `workflow_dispatch` (an input that exists on one
  trigger only reads as silently empty on the other, which would flip
  direct dispatches to non-blocking without anyone asking).
  `release.yml`'s two calls (`publish-maven-central`, always on;
  `publish-registries`, `registries`-gated) pass `blocking: false`.
- Job-level `continue-on-error` was rejected by review: it would also
  swallow the pre-publish security steps — the build-attestation
  verification that stops bytes swapped onto a release from riding a
  trusted publisher, and the CVE-2026-111943 CA-compromise patch whose
  post-condition is a supply-chain alarm. So every publish leg carries
  `continue-on-error: ${{ !inputs.blocking }}` on exactly the steps
  that talk to a registry: PyPI's publish (both targets), npm's publish
  action (both legs), the crates.io publish loop, NuGet's push, Maven's
  deploy and AAR-publish steps, Chocolatey's push. The inline
  `publish-pypi`/`publish-nuget` jobs in `release.yml` carry the same
  step-scoped `continue-on-error: true`.

Direct dispatches keep the default: the operator re-publishing by hand
sees the red. The dry-run and rehearsal legs (`maven-dry-run`,
`repo-signing-dry-run`, the per-registry dry runs) stay blocking on
every path — they exist to catch publish breakage before or without a
release, and their red is the point. The failure signal for the release
path stays where the follow-up is: the orange step in the run view, and
— for Maven — the Central Portal's deployment list.

## Alternatives considered

- **Keep the red run as the signal.** Rejected: with no job depending
  on the publish legs, the red conclusion names the whole release as
  failed when the release is complete. The outstanding work has a
  better home — the orange step and the registry's own view.
- **`continue-on-error` on the `uses:` jobs or at job level.** Rejected:
  the key is illegal on a reusable-workflow call (a dispatch-time
  startup failure for every future release), and at job level it
  swallows the provenance and CA-compromise pre-flights — a
  supply-chain alarm must never ride an orange step into a green run.
- **Move the publishes into a follow-up workflow the release dispatches.**
  Rejected for now: it moves publishing off the run that built the
  assets and adds a second dispatch to reason about, while the recovery
  arm this decision leans on already exists and is documented
  (RELEASING.md, "Failure recovery").

## Consequences

- A green release run asserts the release published, not that every
  registry landed; the gap is visible as the orange step and recoverable
  by the re-dispatch.
- The security boundary is explicit and testable by inspection: steps
  that verify provenance, patch the CA store, check artifact counts,
  pack or install-verify packages, or exchange credentials never carry
  `continue-on-error`; only the steps that push to a registry do.
- `slack-announce` fires with an orange publish step — correct: the
  release it announces is out; the artifacts arrive on the registry
  minutes later or by the recovery dispatch.
- The rehearsal paths keep their red.
- RELEASING.md's failure recovery records the class explicitly: a
  registry-publish failure is the one failure that leaves the release
  run green.

## Later references

[ADR-0932](./0932-registry-publish-failures-fail-red.md) supersedes this
decision: registry-publish failures now fail red on both chained and direct
runs so missed publishes are immediately visible, while keeping every
registry-publish job a leaf job in `release.yml` so nothing downstream is
blocked.
