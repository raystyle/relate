---
type: adr
area: engine
claim: f53885bfe1a994f7aed281e0a0b4a20db69d9e9a
date: 2026-11-30
deciders: Relate maintainers
name: 0740-shared-body-descent-skeleton
status: proposed
tags:
  - executor
  - planner
  - semantics
title: One shared body-descent skeleton carries the nested-body projects-rows classification
REFERENCES:
  - "[[adr/0210-call-in-transactions-batching]]"
  - "[[adr/0287-catalog-ddl-unit-output-in-next-chains]]"
  - "[[adr/0669-in-transactions-batch-pass]]"
---

# 0740: One shared body-descent skeleton carries the nested-body projects-rows classification

## Context

Two layers answer "does this nested body project a statement result of
its own?" — the naming layer (`Query::projects_columns`: does a
subquery body define export columns?) and the executor's row-production
ladder (`clause_spills_rows` folding part → stage → `body_projects_rows`:
does a `CALL { … }` body merge rows back, does a taken conditional
branch retain rows, does a finished stage seed its `NEXT` successor,
[ADR-0287](./0287-catalog-ddl-unit-output-in-next-chains.md)). Each
carried its own full recursion over the same nested-body vocabulary —
the FINAL-stage cursor, the `UNION` arm fold, the `WHEN` branch bodies,
the nested `CALL { … }` body — differing only in the base table
(`RETURN`-only vs the planner's published per-clause table), the
branch/arm breadth (first-branch stand-in vs any-branch), and two
executor-only rulings. A unit-body merge bug shipped through the gap —
one recursion learned that a body ending in a nested unit call is unit,
the other did not — and its fix took the minimum remedy: the recursions
stay, documented as twins with the shared invariants spelled on both
sides. The twins also disagreed on shapes validation refuses (an empty
part answered "projects" by one fold and "does not project" by the
other) — fabricated defaults over invariant-bound shapes.

## Decision

The descent is derived once, as a skeleton in the IR — the model crate
that already owns the FINAL-stage cursor — and each layer injects only
its concluding-clause verdict:

- The skeleton (`Query::final_stage_projects_rows`, with the stage-level
  `stage_projects_rows` entry beside it) owns the structure walk: the
  FINAL-stage cursor (a `NEXT`-chained body is judged by its final
  stage, never its first), the any-arm fold over the stage's `UNION`
  arms, and the hand-off of each arm's concluding clause to the injected
  verdict — which receives the skeleton's own descent back for the
  clause's nested bodies. It surfaces the structural invariants instead
  of defaulting over them: a `Query` invariantly carries at least one
  part, a part at least one clause.
- The naming verdict (the IR's `projects_columns`) stays `RETURN`-only
  with its first-branch stand-in: the export shape is a representative
  fact — every `WHEN` branch and `UNION` arm carries the same columns
  (validation refuses the disagreement), so the representative and the
  any-branch fold answer alike on every valid body.
- The executor's verdict keeps the planner's published per-clause table
  as its base with its two refinements: a conditional spills rows when
  any branch (or the `ELSE`) does, and a batched `CALL { … }` always
  spills (pass-through, status and pad rows,
  [ADR-0210](./0210-call-in-transactions-batching.md) /
  [ADR-0669](./0669-in-transactions-batch-pass.md)). The executor's
  part/stage/body ladder is deleted; its body and stage entries become
  thin delegations to the skeleton.

The two verdicts agree on every nested-body shape by construction; a
regression test pins their agreement over that vocabulary so a new
nesting arm added to one verdict fails until its twin lands.

## Alternatives considered

- **Keep the documented twins** (the prior minimum remedy) — rejected:
  coordination docs do not compile, and the drift already shipped one
  bug.
- **Skeleton in the planner, beside the per-clause table** — rejected:
  the descent is `Query`-structure logic; the model crate is the lowest
  home shared by both injectors, and the naming verdict's consumers read
  it as a `Query` fact. A planner home would delete
  `Query::projects_columns` and re-route its consumers for no structural
  gain.
- **Unify the branch breadth into the skeleton** (any-branch for both
  verdicts) — rejected: the first-branch stand-in *is* the naming
  semantics and the any-branch fold *is* the runtime semantics; forcing
  one breadth would bake a layer policy into the skeleton. The breadth
  difference is benign under the validated representative agreement.
- **Fold the batched-call ruling into the skeleton** — rejected: it is a
  row-multiplicity fact, not a columns fact — the naming layer must keep
  a unit batched call columnless.

## Consequences

A new nesting shape or a cursor change lands once, in the skeleton. Each
layer owns a clause-level verdict only; the verdicts' nested-body arm
sets stay lockstep, pinned by the agreement test and by the naming
verdict's exhaustive match — a new IR variant is a compile error in both
verdicts' homes (the naming match lists every arm; the executor's leaf
delegation hits the planner table's exhaustive arms), never a silent
divergence the test cannot see. Degenerate shapes now
surface as broken invariants instead of fabricating divergent answers —
validation already refuses them earlier (`empty query part`). Behavior
is preserved on every validated body: the naming layer's arm breadth
moves from last-arm to any-arm, equivalent under the `UNION requires
same columns` rule. The parser-AST copy of the naming fold stays
separate by design: it speaks the pre-lowering vocabulary, and the
front's lowering is the bridge between them.
