---
type: adr
area: infra
claim: 093eb3d85d596e90a73fb48af914f65f12a00a82
date: 2026-12-20
deciders: the maintainers
name: 0965-duplicate-code-report-is-advisory
status: accepted
tags:
  - ci
  - xtask
  - duplication
title: A duplicate-code report on the change is advisory, and becomes a gate only at measured 60% precision
REFERENCES:
  - "[[adr/0958-code-shape-rules-are-an-xtask-gate]]"
  - "[[adr/0963-clippy-lint-policy-and-expect-baselines]]"
---

# ADR-0965: A duplicate-code report on the change is advisory, and becomes a gate only at measured 60% precision

## Context

Copy-paste duplication is the largest class of findings the review lanes
fix by hand: across the last 120 merged pull requests it accounts for
256 fixed findings in 64 pull requests. The existing near-duplicate tool
in the review pipeline compares only the units a change touched, so it
cannot see a clone whose twin is untouched, and the tree has no measure of
duplication at all.

A token-window detector was prototyped and measured on the tree. It lexes
each tracked `.rs` file, drops doc attributes, `use` items and items gated
by `#[test]` or `#[cfg(test)]`, normalises identifiers (keywords kept) and
literals (kept by kind), and groups equal windows. On production code,
without filtering, a 150-token window covers 38,627 tokens in 100 files.
Judging samples by reading the code, strictly:

| setting | judged | true positive | borderline | false positive | score |
| --- | --- | --- | --- | --- | --- |
| 150 tokens, literals up to 10%, arrows up to 3% | 20 | 6 | 2 | 12 | 35% |
| 150 tokens, literals up to 5%, arrows up to 3%, test items skipped | 20 | 6 | 3 | 11 | 38% |
| 200 tokens, same filters | 13 (all) | 5 | 2 | 6 | 46% |

(score = true positives plus half the borderlines, over the judged samples.)
The recurring false positives are exhaustive match-arm tables, trait
implementation boilerplate, and mutable and immutable twin traversals the
language cannot unify. The true positives are mostly verbatim cross-crate
copies. The judging was one model pass with no second reader, so each
score carries roughly fifteen points of uncertainty.

A gate that fails on a finding at this precision trains authors to
waive, and a waiver list that grows defeats the ratchet it belongs to.

## Decision

`cargo xtask dup` is an advisory report. It never fails on a finding.

- It compares the working tree with the merge base of `--base`
  (default `origin/main`) and reports each run of clone windows of 200
  tokens or more that exists in the tree and not at the merge base, and
  touches a file the change modified, as `<path>:<lines> == <path>:<lines>`.
- A window is not a clone when more than 5% of its tokens are literals
  (a data table) or more than 3% are `=>` (a match-arm table).
- Test files, `benches/`, `examples/`, the two generated tables and the
  experimental Vortex lab are outside the scan.
- Output goes to the job log and, when `GITHUB_STEP_SUMMARY` is set, to the
  job summary. Exit status is 0 with or without findings and 2 only for a
  usage, git or lex error, so a broken tool is visible and a finding is not
  a failure.
- It runs in the lint stage beside the other `xtask` gates.

## Re-entry condition for a gate

The report becomes a gate, with a shrink-only per-file baseline on the
shared ratchet plumbing, only when its precision is measured at 60% or more
(true positives plus half the borderlines) on at least 30 independently
judged samples, with a second reader on a share of them. Until then it
stays advisory and no baseline file exists.

## Consequences

- A reviewer sees a newly introduced clone without a model pass, and the
  review lanes can drop the duplication checks the report covers.
- A false positive costs a glance, not a waiver.
- The tool reads every tracked source twice (merge base and tree) and takes
  about 20 seconds on a warm cache.
- The measured precision, the filters, and the re-entry condition are
  recorded here so a later gate proposal starts from the evidence.

## Later references

- The re-entry condition was measured on the whole production tree: the
  report at a 150-token window (the 200-token window yields only 11 runs,
  too few for the 30-sample requirement) finds 30 clone runs. Two readers
  judged all 30 independently, one reading the code of every place and
  the other a second model reading it without sight of the first's
  verdicts. Precision (true positives plus half the borderlines) was 28%
  (5 true positive, 7 borderline, 18 false positive) and 30% (7, 4, 19),
  with 25 of 30 verdicts agreeing, against the 60% bar. Both readers
  called only ten runs real, among them one declared pinned cross-crate
  twin; the remaining false positives are the classes named above
  (validation and token-fact tables, trait-impl twins). The report stays
  advisory, no baseline file exists, and a gate proposal would start from
  a filter that removes those classes, not from a lower bar.
