---
type: adr
area: infra
claim: 865b7e4abc227ac6375aa442d2963a1420787adb
date: 2026-12-21
deciders: the maintainers
name: 0999-every-verification-tool-a-gate-trusts-has-a-register-row
status: proposed
tags:
  - ci
  - testing
  - verification
title: Every verification tool a gate trusts has a register row, and a guard keeps the register in step with the gates
---

# ADR-0999: Every verification tool a gate trusts has a register row, and a guard keeps the register in step with the gates

## Context

A gate is only as good as the tool that decides for it. The gates table says what each gate checks; it does not say which tool decides, which version of it we run, or whether anyone has ever seen it fail. Some tools have a seeded defect in the tree that they must catch (a planted secret, a breaking header, a lossy store). For others nothing shows they can fail: a gate that has never been seen red may be vacuous, and a tool upgrade can silently stop it reporting. Tool qualification in safety standards rates a tool by what its error could let through and by whether another check would catch that error; this ADR keeps that idea and drops the scale.

## Decision

**A register.** `docs/testing/tool-qualification.md`, beside the gates table, holds one row per verification tool a gate depends on: the model checker, the Jepsen and Elle harness, the fuzzers and mutation tester, the workflow and secret scanners, the semver and C-ABI diffs, the crash model, the spec harness, and the review lanes (local rounds and bots). Columns:

- **Decides**: `blocking` (a gate fails a pull request on this tool alone) or `advisory`.
- **Pin**: the version or revision, and the file that holds it.
- **Proof it can fail**: a seeded case (the test or fixture that feeds the tool a known-bad input and requires it to object, by path) or the literal `none yet`.
- **Corpus class**: the class of fixed bug in the re-injection corpus (ADR-0995) that would measure the tool.
- **Re-qualification**: when the pin moves, the author of the pin-moving change re-runs the proof or adds one, and the verification maintainer reviews it.

A blocking tool whose proof is `none yet` is the priority list. Tools that are not verification tools (the build toolchain, the test runner, the dependency auditor's database) are named in one line so their absence is a decision, not an omission.

**A guard.** The gates table gains a `Tools` column naming the register rows each gate relies on. A guard named `tool-register`, one more row in the guard table run by `cargo xtask check-guards`, reads the two tables and the pinned files and fails when:

- a tool named in a gate's `Tools` cell has no register row, or a register row is named by no gate;
- a pin cell does not name an existing file, or the version string it states does not occur in that file;
- a `Proof it can fail` cell is neither a path that exists nor the literal `none yet`.

The guard counts the `none yet` rows and prints the count; it never fails on the count. A ratchet on that count is a later decision. The guard runs no tool and uses no network: running each proof stays in the gate's own tests.

The register and the guard land after this ADR is accepted, as separate changes.

## Consequences

- A new gate cannot land without saying which tool it trusts, and a version bump that forgets the register fails before merge.
- "Never seen to fail" becomes a visible, countable list instead of an assumption.
- Test-only changes that add a seeded case shrink that list and are cheap to review.
- The pin cell is text, so a pin spelled in two files needs both named; the guard can then require one spelling.

## Alternatives

A grade scale from a safety standard: more ceremony than the decisions it would drive; the two plain columns (blocking or advisory, proof or none) rank the same list. A register inside each gate's row: the tools are shared across gates and one row per tool is where a version moves. No guard, reviewer discipline: the gates table already drifted without one, which is why it has drift tests.
