---
type: adr
area: infra
claim: abdda16d3972ffc0b45f871793e6eea1fdf632c6
date: 2026-12-21
deciders: the maintainers
name: 0970-release-dryrun-package-contents-leg
status: accepted
tags:
  - release
  - pypi
  - npm
  - ci
title: The release dry-run assembles the PyPI sdist and the npm packages and checks their contents
REFERENCES:
  - "[[adr/0967-release-dryrun-installer-lane]]"
  - "[[adr/0968-release-dryrun-crates-closure-leg]]"
---

# ADR-0970: The release dry-run assembles the PyPI sdist and the npm packages and checks their contents

## Context

ADR-0967 and ADR-0968 put the installer and the crates closure behind a
per-PR dry-run. The two other registry artifacts, the `relate-db` source
distribution and the `@relate/relate` npm package with its five platform
packages, are also assembled only when a release is cut. A source
distribution that omits a path dependency cannot build, which pip reports at
install time on a user's machine; an npm package whose listed file or library
skill is missing, or whose platform package declares the wrong os or cpu,
installs without its native library.

The existing per-PR checks cover the built wheel's tests and an npm install
smoke that compiles the native library; neither inspects the assembled
archives against what the release would upload.

## Decision

1. **A third leg of the dry-run lane assembles both artifacts and checks
   their contents**, with no engine compile: `maturin sdist` plus `twine
   check`, and `npm pack --dry-run --json`.
2. **The sdist must carry what pip needs to build it.** The library skill,
   licence, readme, manifest and lockfile, and every path dependency of the
   Python binding, where that dependency set comes from the repository's own
   cargo metadata, never from the archive being checked. `cargo metadata`
   must also resolve the unpacked workspace, path dependencies included.
3. **The npm package must be complete.** Every entry of the `files` list and
   the library skill is in the tarball; every `optionalDependencies` entry
   points at a directory whose manifest carries that name and an os and cpu
   pair that agree with it.
4. **Each check is a pure function** over the archive member list or the pack
   report, with seeded violations as canaries; the assembly itself runs in the
   lane. The leg's budget is 10 minutes and it takes the shared Rust CI
   preamble, since `cargo metadata` needs the pinned toolchain.

The invariant is: **what the release would upload to PyPI and npm is
assembled and inspected on every change that can alter it.** Installing the
sdist (a full compile) and installing from a local registry belong to the
heavier tier.

## Alternatives considered

- **Building and installing the wheel and the npm package on every PR.**
  Rejected: both compile the engine, and the existing CI already tests the
  built wheel and an npm install smoke.
- **Deriving the expected members from the sdist's own manifest.** Rejected:
  that checks the archive against itself and can never fail.

## Consequences

- An sdist that cannot resolve its workspace, or an npm package missing a
  file, fails the PR that caused it rather than the release.
- The checks name the pinned asset and package layout; a package rename or a
  new platform package updates them in the same change.

## References

[ADR-0967](./0967-release-dryrun-installer-lane.md),
[ADR-0968](./0968-release-dryrun-crates-closure-leg.md)
