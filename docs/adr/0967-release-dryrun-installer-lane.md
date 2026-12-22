---
type: adr
area: infra
claim: 0eb003e99a41d652c567bb112502158d4a3858ab
date: 2026-12-20
deciders: the maintainers
name: 0967-release-dryrun-installer-lane
status: accepted
tags:
  - release
  - installer
  - ci
title: A per-PR release dry-run lane exercises the installer end to end through its existing seams
REFERENCES:
  - "[[adr/0115-sshsig-release-signing]]"
  - "[[adr/0585-installer-downloads-via-direct-route]]"
  - "[[adr/0586-windows-powershell-installer]]"
---

# ADR-0967: A per-PR release dry-run lane exercises the installer end to end through its existing seams

## Context

Release, installer and packaging steps run only when a release is cut, so a
defect in them is found by the cut itself. The bug history shows this as the
largest group no existing gate covers: of the contract and compatibility bugs
in the build and surface components, about nine in ten reached a release
before they were fixed. The installer is the clearest case. Its unit harness
stubs `curl`, so nothing proves that a real HTTPS download, a real signature
check and a real checksum compare work together against a served release.

The installer already carries two documented, https-only override seams for
the release list and the asset base (ADR-0585, ADR-0586) and verifies a pinned
signing key (ADR-0115) and a checksum for whatever they serve.

## Decision

1. **A dry-run lane runs on every pull request that touches release-affecting
   paths** (the release and publish workflows, the installers and
   distribution manifests, the release scripts, and the lane's own files).
   Other pull requests do not pay for it. It has a 15-minute budget and
   compiles nothing.
2. **The installer leg builds a throwaway release and installs it for real.**
   It serves a version-headed, signed SHA256SUMS and stub assets over local
   HTTPS with a throwaway CA, and drives the unchanged installer through the
   existing seams. No installer behavior, flag or environment variable is
   added, so no public interface changes.
3. **The pinned key is the only thing patched, and the patch is checked.** The
   installer pins its release key, so the lane runs a copy whose pinned-key
   line is replaced by a throwaway key. The copy is derived at run time, and
   the lane fails unless exactly one line matched and the copy differs from the
   shipped file in that line alone.
4. **Verification is proved, not bypassed.** The same lane shows that the
   shipped installer refuses the release (its pinned key does not verify it),
   that a tampered asset is refused by the checksum, that a manifest signed by
   another key is refused, and that a validly signed manifest for another
   version is refused.

The invariant is: **the installer's download, signature and checksum path is
exercised against real HTTPS on every change that can affect it.** The
technique is a hermetic end-to-end run with seeded violations as canaries; the
gate is the lane's CI job.

## Alternatives considered

- **A new base-URL override on the installer.** Rejected: the seams exist.
  Adding a surface only to test it would widen the public interface.
- **Disabling or weakening verification in the test copy.** Rejected: it
  would test a different installer. Only the key differs.
- **Running the whole release workflow on every pull request.** Rejected for
  cost; later tiers cover the packaging and publish legs on a merge queue or
  nightly and before a cut.

## Consequences

- The lane is one leg of a tiered dry-run; the other legs (wheel and npm
  installs from local registries, packaged-artifact smoke, chained publish
  dry-run) land as their own changes.
- The PowerShell installer is not covered yet; its fixture-based tests remain.
- A rename of the pinned-key line or a second pinned key fails the lane,
  which is the intended prompt to update it.

## References

Signing: [ADR-0115](./0115-sshsig-release-signing.md). Download route and
seams: [ADR-0585](./0585-installer-downloads-via-direct-route.md),
[ADR-0586](./0586-windows-powershell-installer.md).
