---
type: adr
area: infra
claim: 22e1baa8be1e5df7b97b49a543fabd36a0f28218
date: 2026-12-20
deciders: Relate maintainers
name: 0960-public-api-stability-gate
status: accepted
tags:
  - ci
  - ffi
  - testing
title: A pull request that breaks the public Rust API or the C header fails CI unless a maintainer approves it
REFERENCES:
  - "[[adr/0057-embedded-c-abi-and-bolt]]"
  - "[[adr/0103-engine-surfaces-testing-layout]]"
---

# 0960: A pull request that breaks the public Rust API or the C header fails CI unless a maintainer approves it

## Context

Two surfaces are contracts other code compiles against: the published
`relate` crate family (`relate::Database` and the crates whose items it
re-exports), and the C header `surfaces/relate-ffi/include/relate.h`, which
every non-Rust client wraps. Until now a signature change, a removed item,
a renumbered enum value or a changed struct layout was caught by review or
by a downstream client failing later. A breaking change to a public
surface already requires explicit human approval; nothing mechanical
enforced that.

## Decision

Two checks run on every pull request, and a break fails the check.

**Rust API.** `cargo semver-checks check-release` runs over every
workspace crate that is published (`publish` not restricted) and that
already exists at the base ref. The baseline is the pull request's merge
base (`--baseline-rev`; the fork point, never the base branch's tip, which a
head behind main would blame for everything main added), not the latest
crates.io release. A per-PR gate
answers "did this change break the API", which the merge base answers
exactly and a registry release cannot: the release lags main, so
registry-relative checking blames every PR for breaks an earlier PR
already approved, and a crate not yet on the registry would have no
baseline at all. A crate the pull request adds has no baseline and is
skipped. The release cut still assigns the version bump; this gate only
keeps breaks visible and intentional at the PR where they land.
The lane compiles rustdoc JSON for two revisions of 18 crates, so it runs
on ready pull requests that change files under `relate/` (where every published crate lives), the root `Cargo.toml` or the gate's own scripts, on the shared
Rust cache, with a 30 minute ceiling and a 20 minute budget (measured: 823 s for 18 crates on a laptop). The tool is
installed from a digest-pinned release tarball.

**C ABI.** `scripts/check_c_abi.py` reduces the header at the base and at
the head to a table of declarations and classifies the difference. Added
functions, enum members, typedefs and constants are additive. A removed or
changed function prototype (return type or parameter types; parameter
names are not part of the ABI), a removed enum member or changed value,
any struct or union field change (appended fields change layout and
size), and a removed or changed typedef or `#define` are breaking. The
check is plain Python over text, runs on every pull request including
drafts, and is unit tested.

**Escape hatch.** A breaking result passes only when the pull request
carries the `api-break-approved` label and the label was applied by a
GitHub user with write access or above who is not the pull request's
author (`scripts/api_gate.py approval`, which reads the issue events live).
The author never counts, so an agent or contributor cannot approve its own
break; removing the label, or a later application by a disqualified actor,
revokes it. The label is read when the gate step runs, so a maintainer
labels the pull request and then re-runs the failed job by hand: the
`pull_request` trigger deliberately does not include `labeled`, because
every label change would otherwise restart the whole matrix. A push after the label revokes it: the label must be newer than the
earliest check suite GitHub opened for the head commit, a server-side
time an author cannot set. The approval jobs carry `pull-requests: read`
(events, pull request, collaborator permission) and `checks: read` (the
check-suite time). The approval does not
replace the existing duty to point the break out in the pull request
description and in the governing ADR.

**Trusted code.** The jobs run the gate scripts from the base ref, not the
pull request's head, so a change that edits its own checker cannot pass
itself (until the base carries the gate, the head copy is used). The
workflow file itself is the head's, which review of `ci.yml` changes covers.

**Canaries.** The gate proves it still fires. `scripts/check-semver-canary.sh`
runs first in the lane over a fixture crate pair where the head removes a
public function, and fails unless `cargo-semver-checks` reports it. The C
checker's test suite mutates the shipped header (removed function, changed
signature, changed enum value, removed enum member) and asserts each is
classified breaking.

**Where it lives.** The jobs are in `.github/workflows/ci.yml`, not the
portable Linux lanes in `.sonic/ci.yml`: the gate needs the pull request's
base ref and its label events, which exist only on the forge.

## Consequences

- A breaking public change is red until a maintainer other than the author
  accepts it, which turns the existing human-escalation rule into a check.
- `relate.h` is classified, not diffed textually; the Go client's
  byte-equality test with its vendored copy stays as it is.
- The lane adds a compile of the baseline revision; on a cold cache that is
  the dominant cost. The crate set is narrowed to the crates the change can
  affect: those owning a changed file and every workspace crate that depends
  on one (a change to the root `Cargo.toml` or `rust-toolchain.toml` affects
  all); the rest cannot differ from the baseline.
- The semver check sees only what rustdoc JSON sees: behavioral breaks and
  feature-flag combinations other than the default are not covered.
- Parameter-name-only edits to the header and doc-comment edits are clean by
  construction.
