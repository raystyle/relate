---
type: adr
area: infra
claim: 1945313c8d0b803e59870f7a30960c077524d682
date: 2026-12-21
deciders: the maintainers
name: 0971-release-dryrun-heavier-tier
status: accepted
tags:
  - release
  - installer
  - ci
title: The release dry-run's heavier tier runs the compiling and cross-OS legs on the merge queue and nightly
REFERENCES:
  - "[[adr/0967-release-dryrun-installer-lane]]"
  - "[[adr/0968-release-dryrun-crates-closure-leg]]"
  - "[[adr/0970-release-dryrun-package-contents-leg]]"
---

# ADR-0971: The release dry-run's heavier tier runs the compiling and cross-OS legs on the merge queue and nightly

## Context

The per-PR dry-run lane (ADR-0967, ADR-0968, ADR-0970) is bounded to legs that
compile nothing and run on one OS. The bugs it cannot see are the ones that
need a compile or another operating system: a crate that packages but does not
build from its archive, a source distribution that cannot be installed, and
the PowerShell installer, whose offline harness stubs out the transport, the
TLS trust and the process boundary.

## Decision

1. **A second workflow, `release-dryrun-t2.yml`, runs the heavier legs** on a
   nightly schedule, on the merge queue when one is enabled, on manual
   dispatch, and on a pull request that edits the workflow or its inputs (a
   change to the lane proves itself once). Each job has a 45-minute budget;
   a run that hits it is a finding, not a cost to wait out.
2. **install.ps1 runs end to end on Windows**, under Windows PowerShell 5.1 and
   PowerShell 7, through the same five scenarios as the shell installer
   (ADR-0967) and the same harness, extended with a second flavor. The one
   differing line is the pinned key, derived at run time and checked to be the
   only difference, with the file's own line endings preserved. The
   throwaway CA is added to the machine's Root store for the run and removed
   afterwards (the runner is ephemeral), and a run that installs is checked by
   the installed file holding exactly the served bytes.
3. **The crates closure is built from its archives**: the verify mode of the
   publish-closure script (ADR-0968) replaces its dispatch-only job.
4. **The PyPI source distribution is installed** into a clean virtual
   environment, compiling the engine as a user without a wheel would, and
   answers a query from outside the repository.

The invariant is: **the legs that need a compile or another OS run before a
release cut on a fixed cadence, whatever the per-PR tier skips.**

## Alternatives considered

- **Running these per PR.** Rejected for cost: each compiles the closure or
  needs a Windows runner, minutes per run on every release-affecting change.
- **Adding an installer override to ease the Windows leg.** Rejected, as in
  ADR-0967: the seams exist, and a new surface only to test it widens the
  public interface.
- **Wiring the facade's extracted build (`cargo xtask check-package`) now.**
  Deferred: it packages the facade alone and fails whenever workspace
  versions are ahead of the registry, so it needs its own fix first; it joins
  the crates job once that lands.

## Consequences

- Windows trust-store changes happen only on an ephemeral hosted runner; a
  self-hosted Windows runner must not run this job.
- The nightly run is the first place these defects surface when no merge
  queue exists.

## References

[ADR-0967](./0967-release-dryrun-installer-lane.md),
[ADR-0968](./0968-release-dryrun-crates-closure-leg.md),
[ADR-0970](./0970-release-dryrun-package-contents-leg.md)
