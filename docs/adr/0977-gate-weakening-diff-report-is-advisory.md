---
type: adr
area: infra
claim: 484009fbc163ed489d467db2059effaa1bf81720
date: 2026-12-21
deciders: the maintainers
name: 0977-gate-weakening-diff-report-is-advisory
status: accepted
tags:
  - ci
  - xtask
  - branch-protection
title: A report of gate-weakening lines in a change is advisory until its policy is decided
REFERENCES:
  - "[[adr/0958-code-shape-rules-are-an-xtask-gate]]"
  - "[[adr/0963-clippy-lint-policy-and-expect-baselines]]"
---

# ADR-0977: A report of gate-weakening lines in a change is advisory until its policy is decided

## Context

The ratchets (shape allowlist, lint baseline, row-vec and publish-closure
lists) and the CI definitions only protect the repository while they are
not weakened. A change can grow an allowlist, drop a gate command from the
lint stage, add `|| true`, or touch the spec harness's expected failures.
Review catches this only if the reviewer looks at those lines.

## Decision

`cargo xtask gate-change [--base REF]` diffs the working tree against the
merge base and lists the lines that weaken a gate: entries added to a
ratchet list, gate commands removed from `.sonic/ci.yml` or a workflow,
`needs:` lines changed, failure-swallowing text added (`continue-on-error`,
`|| true`), and any line naming `EXPECTED_FAILURES`. It prints the report and
appends it to the job summary. It is advisory: it exits 0 whatever it
finds, and 2 only when git cannot be read.

Whether a finding blocks, and behind which approval (a label, code
ownership), is a separate decision for the repository owner; this ADR does
not make it. The report is line-based, so it flags text, not intent: it can
miss a weakening spelled another way and flag a harmless edit, which is why
it does not gate.

## Consequences

- Gate edits become visible in the lint job's summary without a reviewer
  hunting for them.
- Promoting it to a blocking check needs the owner's policy and a measured
  false-positive rate.

## Later references

- The report grows detectors in the same advisory form (still exit 0, still the
  job summary): an added `#[ignore]`, `#[allow]` (skipped once
  `allow_attributes` is denied workspace-wide) or `#[expect]` (reported apart
  as the sanctioned waiver, ADR-0963), a lint level lowered in a
  `Cargo.toml`, a changed `clippy.toml` line, a `-A` flag added to a CI
  command, and an exception added to `deny.toml`.
