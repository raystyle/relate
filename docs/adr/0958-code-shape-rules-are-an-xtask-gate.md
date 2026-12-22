---
type: adr
area: infra
claim: 1a64a7e12e43f1efcdd3737a8845d9f4bebbeed0
date: 2026-12-20
deciders: Relate maintainers
name: 0958-code-shape-rules-are-an-xtask-gate
status: accepted
tags:
  - ci
  - review
  - testing
  - workspace
title: Code-shape rules are an xtask gate with a shrink-only allowlist
REFERENCES:
  - "[[adr/0103-engine-surfaces-testing-layout]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
---

# 0958: Code-shape rules are an xtask gate with a shrink-only allowlist

## Context

AGENTS.md carries a list of code-shape rules. Two of them are mechanical
properties of the source tree, yet they are enforced only by the Stellar
LLM review: no file crosses 1000 lines, and a module has one public path
(never `pub mod x` beside a re-export of `x`). An LLM pass reads a diff,
not the tree, so it misses a file that grew across several PRs, flags
the same site again on every round, and spends model budget on a
question a counter answers. It also leaves an incentive to trim a file
to 999 lines, because the limit is a cliff and not a ratchet.

The repository already gates mechanical invariants through
`cargo xtask check-boundaries` ([ADR-0103](./0103-engine-surfaces-testing-layout.md)),
including an allowlist guard that only shrinks
([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)). This
decision applies that pattern to the code-shape rules.

## Decision

Add `cargo xtask shape`, a deterministic gate that runs over every `.rs`
file git tracks and reads one committed allowlist,
`testing/xtask/shape-allowlist.txt`. It carries two checks.

**File length.** No `.rs` file may exceed 1000 lines unless the allowlist
records it as `file-length <path> <max-lines> -- <reason>`. A recorded
file may shrink but must not grow past its recorded count. A recorded file
that is back within 1000 lines fails until its entry is deleted, so the
list is always exactly the files over the limit and trimming to 999 earns
nothing: the entry is simply removed. Vendored artifacts and frozen
reference records the code-shape rules exempt are not `.rs` sources and
are outside the scan.

**Double public path.** On the parsed syntax tree (`syn`, a dependency of
`xtask` only), a module declared `pub mod x` that the same module also
re-exports from (`pub use x::…`, `pub use self::x::…`, and `pub use
crate::x::…` in a crate root) is flagged. Items under `#[cfg(test)]` are
skipped. Existing sites are baselined in the allowlist as
`double-path <file>::<module> -- <reason>`; a baselined site that no
longer exists fails until its entry is deleted.

**The ratchet.** The allowlist may only shrink. The gate reads the file
as committed at the merge base with `--base` (default `origin/main`) and
fails any entry the working tree adds, and any recorded line count it
raises. A change that excuses a violation by adding an entry therefore
fails; the only ways through are to split the file or drop the re-export.
A base that does not resolve is an error, never a skipped ratchet, so a
shallow clone cannot silently disable the check; CI passes `--base`
explicitly. A merge base that predates the allowlist seeds it.

**Stellar overlap.** These checks make the corresponding Stellar
checklist items redundant: `std-1` (files crossing 1000 lines) and the
recurring-pattern entries "double public path" and "file crossing 1000
lines". Removing them from the Stellar prompts and telling the review
lanes not to report what the gate covers is a separate change, so
for now the prompts are untouched and a duplicate finding is dropped by
checklist id.

**Follow-ups, out of scope here.** An unsquashed-PR check (git history
against the base), a module-level layer check extending the R-rules of
`check-boundaries` to `pub` items in the wrong layer, and a
duplicate-code ratchet (copy-pasted helpers are the largest recurring
class of review finding) are not part of this decision and will each get
their own gate.

## Alternatives considered

- **Keep both rules in the LLM review.** Rejected: the review is
  non-deterministic, diff-scoped and costly, and it cannot see slow growth.
- **A hard cap with no allowlist.** Rejected: three files already exceed
  the limit and the existing double-path sites are widespread, so a hard
  cap would block every unrelated change until they are fixed.
- **Fail only when a file crosses the limit in the PR.** Rejected: a file
  already over the limit could keep growing, which is the creep the rule
  exists to stop.
- **A regex scan instead of `syn`.** Rejected: `pub use` forms (groups,
  `self::`, nested modules, `cfg(test)`) are not reliably matched by text.

## Consequences

- An over-long file or a double public path is a CI failure with a
  `<path>: <reason>` line, before any review.
- The allowlist is the burn-down list: it records the 3 files over the
  limit and the 22 double-path sites at adoption, and shrinks as they are
  fixed.
- `xtask` gains `syn` as a dependency; it is a build tool, not shipped.
- The Stellar prompt diet that removes the overlapped checklist items is
  a later change.
