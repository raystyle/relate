---
type: adr
area: infra
claim: 2d683f93c97fdf90e781562a0d0a9f6c39e0b664
date: 2026-12-21
deciders: Relate maintainers
name: 0995-bug-corpus-reinjection
status: accepted
tags:
  - testing
  - ci
  - verification
title: Fixed bugs are re-injected from a reviewed corpus into a never-merged tree; every gate is measured by reach, trigger and detect; product source carries no corpus code
REFERENCES:
  - "[[adr/0103-engine-surfaces-testing-layout]]"
  - "[[adr/0959-unsafe-code-policy-gate]]"
  - "[[adr/0963-clippy-lint-policy-and-expect-baselines]]"
  - "[[adr/0966-crash-persistence-model]]"
  - "[[adr/0983-switchable-internal-invariant-checks]]"
---

# 0995: Fixed bugs are re-injected from a reviewed corpus into a never-merged tree; every gate is measured by reach, trigger and detect; product source carries no corpus code

## Context

A gate is worth what it would have caught. The repository has many gates and
several hundred fixed bugs, and no measurement that joins them: whether a
gate would have caught a bug is guessed from its description. A corpus of
real, already-fixed bugs, re-injected one at a time, makes the guess a
measurement.

Re-injection is harder than reverting a fix. A sample of 30 fixes across six
weeks of merges, tested with `git apply -R --check` against current main:

- **Only 13% of fixes (4 of 30) have a production diff that reverse-applies**
  whole, and 46% of production hunks (230 of 504). Even the newest week keeps
  75% of hunks and after two to three weeks about 40%: about 40 pull requests
  merge a day, so a stored patch rots in weeks.
- **A fix is not the bug.** The median production diff is 186 changed lines;
  a plain revert also undoes refactors and features bundled with the fix.
- **Failing hunks mostly moved, not vanished.** Of 268 failing hunks, 49%
  sit in a function still in the same file and 13% in another file; 4% are
  gone; 35% have no function anchor.
- **The fix's own test survives.** 96% of the test functions the fixes added
  still exist, which makes them an automatic oracle for a port.

A cfg per bug in product source is the obvious alternative and is rejected
below. [ADR-0983](./0983-switchable-internal-invariant-checks.md) set the
house rule for a test-only switch: one non-default cfg, read in one place.

## Decision

1. **The corpus is reviewed plain files** under `testing/bug-corpus/`, one
   directory per bug, never compiled into a product. Each holds a manifest
   (pull request numbers, class, components, the base commit of the last
   verified port, port tier, witness tests, the test functions the fix added,
   status) and a **minimal bug patch**: only the faulty lines, usually one to
   three hunks, never a plain revert of the whole fix. Pull request numbers
   only; no tracker ids, in the corpus or in this record.
2. **Port ladder, monthly, per bug, stopping at the first verified tier:**
   exact apply; three-way apply against the recorded base; re-anchoring on the
   enclosing function found by a workspace function index; a model-drafted port
   from the fix, the previous patch and the current function text; otherwise
   **retire** with a stated reason ("fixed by deletion" is data).
3. **The witness oracle.** A port verifies only if the witness test fails with
   the bug on and passes with it off, the reach canary and trigger predicate
   both fire inside it, the predicate is false in most of an all-off run
   (above 5% is flagged vacuous), and the all-off tree passes its scoped
   suites. A human reviews every pilot port, every model-drafted port whose
   witness is missing or changed since the fix, and a 10% sample of the rest.
4. **A runtime switch, only in the materialized tree.** A job applies every
   patch to a throwaway worktree at current main, which is never pushed or
   merged. The materializer writes a small module into the lowest shared crate,
   with `corpus_on!`, `corpus_reach!` and `corpus_trigger!`, and each patch is
   the buggy branch guarded by the switch: all-off keeps the fixed behaviour.
   One build then serves every bug. Surfaces and extensions reach the module
   through the same dependency edges the layout already allows
   ([ADR-0103](./0103-engine-surfaces-testing-layout.md)).
5. **Canaries.** `reach` marks that execution passed the fixed code;
   `trigger` marks that the buggy condition held. Both record to a directory
   named by an environment variable, using plain file calls and never the
   engine's storage layer, so crash-model traces are untouched; the browser
   build prints a marker line instead. Trigger predicates are chosen by root
   cause: the guard the fix added; dual evaluation of buggy and fixed
   expressions when both are pure; the panic precondition; the error arm taken;
   `reach-only` for concurrency, ordering and crash timing, whose trigger is
   recorded as not applicable. A predicate must be side-effect free, checked by
   the side-effect check of ADR-0983. Because the canaries also run all-off,
   one run of a gate yields reach and trigger for every bug at once.
6. **Release witness marker.** The materialized tree alone carries a marker
   symbol. Main carries no corpus code except the string that the release and
   dry-run artifact checks reject, in the manner of ADR-0983's witness; a
   fixture artifact carrying it must fail them.
7. **Definitions.** For one bug and one gate:
   - **reached**: some run of the gate passed the canary;
   - **triggered**: the buggy condition held in a reached run;
   - **detect**: the gate is red with the bug on and green in the all-off
     baseline of the same month, and the red reproduces on a rerun;
   - **hindsight-free detect**: detect with the fix's own added tests, and
     harness scenarios its pull request cites, excluded; this is the gate's
     discovery power and the only number that feeds a gate's yield;
   - **not-run**: the repository's path filters would not run the gate for the
     fix's paths; a finding in itself;
   - **flaky**: a detect that does not reproduce on the rerun; reported, never
     counted as a detect.
   A pair that was not reached is recorded as such and not run.
8. **Two passes.** Pass 1 runs each gate once with every switch off and
   canaries on, giving reach, trigger and the baseline. Pass 2 reruns a gate
   with one bug on only for pairs that triggered, filtered to the triggering
   tests, scenarios or seeds. Gates whose behaviour is not a runtime
   switch (build, toolchain, workflows, shell, manifests) form a static lane
   of plain reverts, run quarterly. Both are secondary to the switch lane.
9. **A monthly lane that never gates a pull request.** It runs on a schedule
   and by manual dispatch, with read-only repository permission, no secrets and
   pinned seeds, and uploads one result file per month. Its results never block
   a merge. Its size is an owner decision; the estimate is about 65 runner-hours
   a month for the full corpus and about 6 for a 20-bug pilot, capped at 100.
10. **Reports.** Per gate: reached, triggered and detected counts, detect
    weighted by severity, unique detects (bugs only this gate catches; a gate
    with none for three months is a retirement candidate) and minutes per
    unique detect; and a table of predicted against measured catches that
    calibrates the classifier that predicted them.
11. **Intake.** Merged fixes are ported weekly into one bot pull request
    touching only the corpus directory; reviewing it is the human check. A new
    bug is in the next monthly run or explicitly retired.

## Alternatives considered

- **A cfg per bug in product source.** Puts hundreds of dead buggy branches in
  the engine; every refactor carries and ports them, the rot cost paid by every
  pull request instead of one job. It also contradicts the one-cfg rule above.
- **Plain reverts of the fix commit.** Reverse-apply for 13% of fixes, and
  undoes unrelated changes in the rest.
- **Binary pairs (build the commit before and after the fix).** Kept as an
  optional, weaker historical mode for retired bugs: the gate version no longer
  matches the engine. Never in the headline yield.
- **Line coverage as reach.** An optional cross-check only: instrumented runs
  cost about twice as much and the repository has no coverage tooling.

## Consequences

- Gates are compared by measured discovery power, and retired or promoted on it.
- Ports are a monthly cost, bounded by the retire step and the witness oracle.
- Bugs sharing a site can conflict: patches apply in fix order and each is
  verified alone.
- Concurrency, crash-timing and compile-time bugs cannot be runtime switches;
  they are `reach-only` or static.
- The pilot leans toward small diffs and flatters port rates; the first
  scale-out batches measure the real rate.
