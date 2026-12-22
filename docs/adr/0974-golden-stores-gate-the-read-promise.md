---
type: adr
area: infra
claim: 244fc0eb70f51a14df14d3ce2610a84120db77ca
date: 2026-12-21
deciders: Relate maintainers
name: 0974-golden-stores-gate-the-read-promise
status: accepted
tags:
  - testing
  - storage
title: Golden stores written by released binaries gate the read promise of every format generation
REFERENCES:
  - "[[adr/0115-sshsig-release-signing]]"
  - "[[adr/0127-store-version-compatibility]]"
  - "[[adr/0854-legacy-store-migrates-at-first-publishing-checkpoint]]"
---

# 0974: Golden stores written by released binaries gate the read promise of every format generation

## Context

[ADR-0127](./0127-store-version-compatibility.md) promises that every
version in a subsystem's readable set opens and migrates without user
action, and [ADR-0854](./0854-legacy-store-migrates-at-first-publishing-checkpoint.md)
adds that a session which commits nothing leaves a legacy store
byte-identical. The only fixtures behind that promise are stores from the
first releases, written before the rename, plus one small checkpoint-only
store from a later release. No fixture exists for the format every recent
release writes, so a change that breaks the opening of those stores passes
every test; the escaped compatibility defects of the release line were
found by users. A fixture produced by the engine under test proves only
that the engine reads what it writes.

## Decision

1. **The promise is unchanged.** This decision adds a check, not a
   guarantee: what the two accepted decisions above promise is what the
   gate holds, no more.
2. **A golden set is written by a release, never by the change under
   test.** A producer script downloads a released binary, verifies it
   against the release's signed checksums
   ([ADR-0115](./0115-sshsig-release-signing.md)), and builds the stores
   with it. A set records, per store, the producing version, a hash of
   every file, what the store holds, and the answers a fixed query set
   gave when the producing release read it.
3. **One committed set per format generation.** A generation is a range of
   releases that write the same format markers. The committed sets stay
   within a fixed size budget; sets of other releases are release assets,
   not committed files. A committed set is never edited: a store written
   by a newer release is a new set.
4. **The gate runs on every pull request.** For every committed set, the
   engine under test opens each store read-only and leaves it
   byte-identical, answers the recorded queries as recorded, leaves it
   byte-identical after a writable open that commits nothing where the
   store has no WAL tail, and after a commit migrates it so that a reopen
   answers as recorded. A modified golden file fails the hash check.
5. **The registry drives coverage.** A format marker the version registry
   declares as written by a release must be covered by a committed set;
   a change to the registry that leaves one uncovered fails. A marker no
   release has written yet is listed as pending and is covered by the
   first release that writes it. The check lands in a change after this
   one; until then the registry is compared by review.
6. **The experimental Vortex and rkyv codecs are excluded** from the
   corpus and the gate, as from every new gate, until their code is
   reworked and re-enters through its own decision.

## Deferred decisions

Not decided here: a promise that the previous release reads what the
current one wrote; running the previous release's binary over the new
store; the container build that checks the oldest supported C library;
a scheduled run over every release; an integrity command that checks a
store without opening it.

## Alternatives considered

- **Generate the corpus from the engine under test.** Rejected: it cannot
  fail when the format changes, because both sides change together.
- **Commit every release's set.** Rejected for now: the size grows with
  every release while the format changes rarely; the boundary sets carry
  the check and the release assets carry the rest.
- **Hand-list the covered versions in the gate.** Rejected: a second list
  drifts from the registry; coverage is derived from it.

## Consequences

- The format of the current generation is checked on every change, which
  no test does today.
- A new format generation needs a release before its golden can exist; the
  pending list makes that window visible.
- The recorded answers are a contract: changing one needs the same review
  as changing a query result.

## Later references

- Decision 5's coverage check landed as a test in the storage crate that reads
  the version registry and the committed stores' own bytes, with a pending
  list and a list of released markers no committed set carries yet; both lists
  can only shrink.
