---
type: adr
area: cypher
claim: ba5ee340c8026855f4c049317378e5049184c1f5
date: 2026-12-05
deciders: Relate maintainers
name: 0787-aggregate-boolean-operand-typed-in-projection
status: accepted
tags:
  - dialect
  - expressions
title: An aggregate's return type is a projection item's compile-time boolean-operand fact
REFERENCES:
  - "[[adr/0566-compile-time-static-rejections-are-syntax-errors]]"
  - "[[adr/0715-builtin-list-result-in-boolean-position-is-an-error]]"
  - "[[adr/0761-and-or-stop-once-the-left-operand-decides]]"
---

# 0787: An aggregate's return type is a projection item's compile-time boolean-operand fact

## Context

The absorbing-constant fold ([ADR-0761](./0761-and-or-stop-once-the-left-operand-decides.md))
answers `count(*) OR true` and `count(n) AND false` at evaluation time —
`true` and `false` without ever running the count — so an aggregate in
a projection's boolean operand reached no type question at all. The
reference engine (Neo4j Enterprise 2026.10.2, probed 2026-12-05 over
its legacy message family, the default dialect and `CYPHER 25`
agreeing) types those operands during semantic analysis and rejects at
compile time, whatever the row count: `count` is an Integer, `sum` and
`avg` the temporal-numbers union `Float, Integer or Duration`,
`stDev`/`stDevP`/`percentileCont` a Float, `percentileDisc` `Float or
Integer`, `collect` a list — the list rule's own coercion sentence
([ADR-0715](./0715-builtin-list-result-in-boolean-position-is-an-error.md))
— and `min`/`max` undecided, answered per row. The same typing carries
through a `WITH` binding (`WITH count(*) AS c WHERE c OR true` names
Integer) and through a subquery body's projection items, and reaches
an aggregate embedded in the operand's arithmetic
(`count(*) + 1 OR true`), behind an argument-decided call
(`head([count(*)]) OR true`) and inside a `coalesce()` union.

The reference's own position split, probed the same round: every
predicate slot and every non-projection expression answers the
aggregation-placement error first (`WHERE count(*) OR true` and
`SET n.x = count(*) OR true` are `Invalid use of aggregating function
count(…) in this context`), while a projection tail's `ORDER BY` slot
is typed.

## Decision

The derived result type model gains the aggregates' kind-decided
returns, keyed by the IR aggregate contracts' kind so a future
aggregate fails to compile until its return is decided, and the
boolean-position policy reads them in the one position the reference
types: a *projection item's* boolean operands — the scope-ordered
pass's item slot, `RETURN` and `WITH` items and subquery bodies
included, plus the carried bindings a projection hands its tail
`WHERE` and the next clause. Everywhere else — every predicate slot,
every non-projection expression, and the position-blind front battery —
an aggregate anywhere in the operand defers to the aggregation-placement
rules that own it, so their rejections stay first, exactly as before.

Two deliberate divergences ride the same split, both recorded here: a
`WITH` tail's `WHERE` is a predicate slot on the engine's side of the
line (the reference types a direct aggregate there; the engine keeps
the aggregation-placement error winning — the one-rule split, every
predicate slot defers), and `min`/`max` stay undecided (the reference
answers them per row — its aggregation detection drops the call from
the projection — where the engine's keyless-aggregation discovery keeps
one row for the whole match, so the fold's one-row answers stand).

## Consequences

- `RETURN count(*) OR true` is the compile-time `Type mismatch:
  expected Boolean but was Integer`; a `sum` operand names the union;
  a `collect` operand answers ADR-0715's coercion sentence.
- `WHERE count(*) OR true`, `SET n.x = count(*) OR true` and every
  other placement-owned position keep the aggregation-placement
  rejection's precedence, the reference's own first answer there.
- The fold's non-aggregate behaviour is untouched: undefined-variable
  resolution and the dead-operand value skip keep their pins; the
  aggregate fold pins re-pin to the compile-time rejections.
- A projection tail's `ORDER BY` slot keeps the planner's ORDER BY
  aggregation rules answering first — the reference types it, a
  recorded divergence this decision does not move.
- The `collect` aggregate joining ADR-0715's call arm, and that rule's
  one sentence for every list arm, are recorded in ADR-0715's Later
  references.

## Later references

[ADR-0789](./0789-list-element-and-projection-aggregate-typed-operands.md)
extends the projection item's aggregate typing to the arithmetic operand
rule and gives `collect` its argument's element kind (`List<Integer>`);
the position split and the `min`/`max` divergence recorded here are
unchanged.
