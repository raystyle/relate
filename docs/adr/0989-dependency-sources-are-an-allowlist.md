---
type: adr
area: infra
claim: 39767fc64184eadb455814dfa28ee7cef0466be9
date: 2026-12-21
deciders: the maintainers
name: 0989-dependency-sources-are-an-allowlist
status: accepted
tags:
  - ci
  - dependencies
  - security
title: Dependencies may come only from crates.io, checked on every pull request that touches them
REFERENCES:
  - "[[adr/0980-zizmor-baseline-ratchet-for-workflow-files]]"
---

# ADR-0989: Dependencies may come only from crates.io, checked on every pull request that touches them

## Context

Every crate in `Cargo.lock` is resolved from the crates.io index today (all
562 entries). Nothing enforces that. A manifest edit that adds a `git`
dependency, a dependency from an alternative registry, or a patch to another
source puts code into the build from a place no advisory scan covers and no
release signature protects; it is also the shape of a supply-chain attack on a
pull request. The weekly advisory scan reads the lock but never asks where an
entry came from, and `deny.toml` carried no `[sources]` policy, so
cargo-deny's defaults (warn) applied.

## Decision

`deny.toml` gains a `[sources]` section: `unknown-registry = "deny"`,
`unknown-git = "deny"`, `allow-registry` holding only the crates.io index,
`allow-git` empty. The cargo-deny workflow gains a `sources` job that runs
`cargo deny check sources` on a pull request that touches a manifest, the
lock, `deny.toml` or the installer, and on dispatch. The advisories scan stays
scheduled.

A pull request that touches a manifest or the lock also runs the advisories
check, failing only on advisories that hit a package the PR adds or whose
version it changes relative to the merge-base lock; an older advisory stays
with the scheduled scan, so a PR never fails for a finding it did not
introduce. That check is implemented in a follow-up change.

A source outside the allowlist needs a deliberate `allow-git` or
`allow-registry` entry with its reason, reviewed like any dependency decision
(R6, ADR-0103).

## Consequences

- The check reads the lock and `cargo metadata`, builds nothing, and takes
  seconds after the pinned installer. A fixture with a git dependency fails it.
- The Vortex fork, if it returns as a git dependency, needs its own `allow-git`
  entry; it is excluded from the workspace today and adds none.
- Not a replacement for review of what a new crates.io dependency does; it
  closes the "where from" half only.

## Later references

Both pull-request jobs (`sources` and the advisories check for packages a PR
introduces) judge a PR by the merge base's `deny.toml`, read with
`git show`, never the PR's own copy. A PR that widens the allowlist or adds an
advisory `ignore` entry therefore changes nothing for itself; the change takes
effect once it has landed through review.
