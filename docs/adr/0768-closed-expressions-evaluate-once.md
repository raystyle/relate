---
type: adr
area: engine
claim: 727e7de9c2691d328bb5e7a45b29c0568d7ba52c
date: 2026-12-03
deciders: Relate maintainers
name: 0768-closed-expressions-evaluate-once
status: accepted
tags:
  - executor
  - memory
  - perf
title: A closed expression is evaluated once per run and shared across rows
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0503-template-keyed-plan-cache]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0640-executor-expression-memo-tiers]]"
  - "[[adr/0761-and-or-stop-once-the-left-operand-decides]]"
---

# 0768: A closed expression is evaluated once per run and shared across rows

## Context

A projection, filter or `UNWIND` source that does not depend on the row is
still evaluated once per row. When its value is a list or map, every row gets
a fresh allocation. A 512-element string comprehension carried across 404 000
rows hits the per-allocation cap ([ADR-0463](./0463-expression-allocation-budget.md))
and, with the cap off, peaks near 17 GB; the same list written as a literal or
passed as a parameter stays near 220 MB.

The difference is not the list but where it lives. The statement normalizer
([ADR-0503](./0503-template-keyed-plan-cache.md)) turns a
literal list into a parameter, and reading a parameter clones an `Arc`, so every
row shares one allocation and the workspace charges it once. A comprehension is
a real expression with its own bound identifier and a function call, so it is
rebuilt per row.

The executor already holds the pieces for a fix. One stability fact — no
nondeterministic or clock-sampling call, no scope-bearing form — backs the
evaluate-early policies for `LIMIT`/`SKIP` bounds and the pattern kernels, and
[ADR-0640](./0640-executor-expression-memo-tiers.md) names a no-key tier for a
value constant for the stage. Neither reaches projection, filter or `UNWIND`
expressions.

## Decision

1. **One closed-expression gate.** An expression is closed when it reads no
   row variable (identifiers bound inside it — a comprehension, quantifier or
   `reduce` variable — are local, not row reads), calls no nondeterministic or
   clock-sampling function, contains no scope-bearing form, and reads no
   write-clause view. The gate extends the existing stability fact; it is not a
   second classifier, and the function registry's nondeterminism flag stays its
   only source for calls.
2. **Evaluate once per operator run, lazily.** The operator classifies each
   expression once at setup. A closed, non-leaf expression (a literal, a
   parameter or an already folded value is a leaf) evaluates on the first row
   that reaches it, keeps the value in a slot owned by that run, and hands each
   later row a clone. A cloned list or map shares its allocation, so the
   workspace charges it once.
3. **Evaluation stays where the row evaluator would reach it.** The first
   evaluation happens at the point of use, never at setup, so an expression
   behind a short-circuit ([ADR-0761](./0761-and-or-stop-once-the-left-operand-decides.md)),
   an untaken `CASE` branch or an empty input is never evaluated and never
   errors. An error is not cached: it propagates from the first evaluation
   exactly as it does today.
4. **Scope is one run of one operator.** Nothing persists across statements,
   and the plan cache keys on the template as before; the value dies with the
   run. The per-allocation cap ([ADR-0463](./0463-expression-allocation-budget.md))
   is still checked, once, when the value is built.
5. **A keyed, query-wide memo is not decided here.** Extending
   [ADR-0640](./0640-executor-expression-memo-tiers.md)'s hashed tiers to
   projection expressions needs measurements of repetition and hit rate on
   real workloads; it can reuse this gate and is a later decision.

## Alternatives considered

- **Fold closed expressions at lowering into a constant.** Rejected: lowering
  has no function evaluator, and evaluating there would surface errors at plan
  time for expressions a statement never reaches.
- **A keyed memo for every pure expression.** Rejected as the fix: a closed
  expression needs no key, so hashing is pure cost, and a hash hit is served
  without an equality check ([ADR-0640](./0640-executor-expression-memo-tiers.md)).
- **Teach the normalizer to collapse comprehensions into parameters.**
  Rejected: the normalizer works on tokens and cannot prove purity.
- **Raise or disable the expression cap.** Rejected: memory still grows with
  rows times list size, against [ADR-0555](./0555-operators-stream-rows-never-accumulate.md).

## Consequences

- Peak memory of a closed list or map carried across rows is independent of the
  row count, and its time cost is one evaluation.
- Correctness now rests on the gate being exact: a nondeterministic function
  missing its registry flag would be frozen to one value per run. A new
  function row must declare nondeterminism, and the gate's tests pin the set.
- The change ships with a peak-memory test over a growing row count, a
  differential test that `rand()` and `randomUUID()` still differ per row, and
  a test that an unreached closed expression does not error.
- Observability for the new slot (for example a `PROFILE` counter beside the
  memo counters of [ADR-0654](./0654-profile-expression-memo-counters-and-bytes.md))
  is left to the implementation PR.
