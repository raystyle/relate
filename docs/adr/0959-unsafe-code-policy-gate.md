---
type: adr
area: infra
claim: ac92ce2f3b303cd9b103f525718f68da414fae63
date: 2026-12-20
deciders: the maintainers
name: 0959-unsafe-code-policy-gate
status: accepted
tags:
  - unsafe
  - lints
  - xtask
title: Unsafe code is policed by a forbid on every crate that has none, and a structural check that keeps it so
REFERENCES:
  - "[[adr/0103-engine-surfaces-testing-layout]]"
---

# ADR-0959: Unsafe code is policed by a forbid on every crate that has none, and a structural check that keeps it so

## Context

Most of the workspace never needs `unsafe`: of the 50 crates, 33 contain
none in any source, test, bench or example. Nothing stopped a first `unsafe`
from appearing in one of them, and every review of such a crate had to ask
whether a change had slipped one in. Separately, an `unsafe fn` body is
itself an unsafe context in edition 2021, so the unsafe operations inside it
carry no marker and no obligation to say why they are sound.

The crates that do need `unsafe` (the C ABI, the SIMD and allocator-facing
engine code, the storage and test-support shims) are few and known. The
policy question is how to keep that set from growing silently, and how to make
the unsafe that remains explicit.

## Decision

1. **`#![forbid(unsafe_code)]` on every crate with no `unsafe`.** The
   attribute sits in the root of every target of such a crate: library,
   binary, integration test, bench, example and build script. A later
   `unsafe` in the crate is then a compile error, not a review find, and
   `allow` cannot lift it.
2. **`unsafe_op_in_unsafe_fn = "deny"` workspace-wide**, declared once in the
   root manifest's `[workspace.lints.rust]` table, which every member
   inherits through `[lints] workspace = true`. Each unsafe operation inside
   an `unsafe fn` sits in its own `unsafe` block carrying a `SAFETY` comment.
   The table is the one seam for workspace lint policy; further lints are
   added to it, not to member manifests.
3. **A structural check, `cargo xtask check-unsafe`.** It derives each crate's
   status from its sources (the word `unsafe` outside comments and string and
   char literals, in any Rust file under the crate) and fails when a crate
   with none lacks the forbid in any target root, when the workspace table
   does not deny `unsafe_op_in_unsafe_fn`, or when a member does not inherit
   the table. It runs in the CI lint stage beside `check-boundaries`.

4. **Experimental Vortex code is excluded, explicitly.** The standalone
   Vortex lab crate is outside the workspace and is named, with its reason,
   in the check's exclusion list; the check prints that entry on every run
   and fails if the entry goes stale or if the excluded crate becomes a workspace member, which is the signal to drop it. Code behind the Vortex storage
   feature in member crates is not edited for this policy: those crates
   carry `unsafe` already and are not forbidden. **Re-entry condition:** the
   Vortex integration is reworked into a supported feature and rejoins the
   workspace; the same change drops the exclusion entry, applies the forbid
   or documents the `unsafe`, and brings the code under the lint seam.

The invariant is: **no `unsafe` outside the crates that do not carry the
forbid, and that set only changes by a reviewed edit.** The set is never
listed anywhere: it is the complement of the crates carrying the forbid, so
there is no second list to drift. Introducing `unsafe` into a forbidden crate
requires removing its forbid in the same diff, which is the review signal.

The technique is lint plus structural check: the compiler enforces the
forbid; the xtask check enforces that the forbid is present wherever it can
hold, so a crate cannot be left uncovered by omission.

## Alternatives considered

- **`unsafe_code = "forbid"` in the workspace table, relaxed per crate.**
  Rejected: a member that inherits the table cannot add lints of its own, and
  an unsafe-using crate would need to opt out of inheritance entirely,
  losing every other workspace lint. Source-level attributes keep one table.
- **The forbid only on library roots.** Rejected: each test, bench and
  example is its own crate, and unsafe there is real unsafe.
- **Review only, as before.** Rejected: it spends reviewer attention on a
  question a compiler answers exactly.
- **A source parser in the check.** Rejected for now: masking comments and
  literals is enough, and errs toward calling a crate unsafe. The other
  direction cannot be wrong, since a forbid on a crate that uses `unsafe`
  does not compile.

## Consequences

- A new crate must carry the forbid in every target root, or contain
  `unsafe`; the check names the root that lacks it.
- A crate whose only `unsafe` is in a test or example is not forbidden at
  all, by the conservative whole-crate rule. Narrowing that is a later,
  separate decision.
- Wider unsafe verification (Miri, loom) starts from a known and small set
  of crates.

## References

The layout and the dependency-boundary check this one sits beside are
[ADR-0103](./0103-engine-surfaces-testing-layout.md).
