---
type: adr
area: infra
claim: fd9547144e9ee23ff676dc40c5764da2964fe9d8
date: 2026-12-21
deciders: the maintainers
name: 0968-release-dryrun-crates-closure-leg
status: accepted
tags:
  - release
  - crates
  - ci
title: The release dry-run packages the whole publish closure on every release-affecting PR
REFERENCES:
  - "[[adr/0967-release-dryrun-installer-lane]]"
  - "[[adr/0665-vortex-columnar-property-store]]"
---

# ADR-0968: The release dry-run packages the whole publish closure on every release-affecting PR

## Context

ADR-0967 introduced the per-PR release dry-run lane with its installer leg.
The publish stage is the next largest source of release-time failures: a crate
whose manifest cannot be packaged (an unversioned or path-only dependency, a
file excluded from the package, a crate added to the release but not to the
order) is found only when the release publishes. The existing package check
covers two property-store crates only (ADR-0665); the publish set and its
order are owned by one script, `scripts/crates_publish_order.py`.

## Decision

1. **The existing publish-closure script is generalised, not duplicated.**
   `scripts/check-package.sh` (ADR-0665, ADR-0677) packaged two property-store
   crates by a hand-kept list. It now packages every crate the release
   publishes in one `cargo package` invocation (cargo orders the members
   itself; order is not asserted), and no second script exists.
2. **The publish set is not restated.** The crate set comes from
   `scripts/crates_publish_order.py`, so a change to the release set changes
   this gate with it; an empty answer fails, and so does a failing script.
3. **Two modes with different costs.** The default is `--no-verify`: the
   archive is assembled and its manifest validated, compiling nothing, so it
   runs per release-affecting PR (budget 10 minutes; the lane's path filter
   is widened to manifests and the lockfile). `--verify` additionally builds
   every crate from its archive and runs only on manual dispatch until the
   merge-queue tier lands (budget 40 minutes, cold).
4. **What each mode catches.** `--no-verify` catches manifests cargo cannot
   package: unversioned or path-only dependencies, excluded files cargo
   reports, publish-set drift. It does not catch a crate that packages but
   does not build from its archive (missing include files, build.rs inputs,
   feature combinations the archive drops: B064, B577, B014); those are
   deferred to `--verify`.

The invariant is: **every change to a manifest or the release set proves the
whole publish closure packages; the heavier tier proves it builds from the
archives.** The facade-only extracted build, `cargo xtask check-package`,
stays as it is.

## Alternatives considered

- **A second script beside the two-crate check.** Rejected: one canonical
  helper per policy; the two-crate list is a second copy of the publish set.
- **Verification on every PR.** Rejected for cost: it compiles the closure
  (about four minutes warm locally); the per-PR mode finds manifest defects at
  a fraction of the time.

## Consequences

- A manifest that cannot be packaged fails the PR that introduced it.
- Pre-cut version skew (internal path dependencies ahead of the registry)
  does not trip the leg, because cargo resolves the workspace members
  together in one invocation.

## References

[ADR-0967](./0967-release-dryrun-installer-lane.md),
[ADR-0665](./0665-vortex-columnar-property-store.md)
