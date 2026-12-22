---
type: adr
area: cypher
claim: b1cfd2842389d9cbbe591516f7a9eb0d7941f78e
date: 2026-12-03
deciders: Relate maintainers
name: 0761-and-or-stop-once-the-left-operand-decides
status: accepted
tags:
  - executor
  - expressions
  - semantics
title: AND and OR stop once the left operand decides the result
REFERENCES:
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
---

# ADR-0761: AND and OR stop once the left operand decides the result

## Context

`WITH 0 AS x RETURN x = 1 AND 1/x > 0` raised a division by zero in
Relate where Neo4j returns `false`. Both operands of `AND`, `OR` were
always evaluated, so a guard on the left did not protect the right
(`x <> 0 AND y % x = 0`, `i < size(l) AND l[i] = …`). Queries written
for Neo4j rely on this, and the difference turns working queries into
errors. Cypher does not promise an evaluation order, but the reference
implementation behaves this way and portable guards depend on it.

## Decision

1. **Left to right, stop when decided.** The scalar evaluator reads the
   left operand of `AND` first; a false left answers `false` without
   evaluating the right. For `OR`, a true left answers `true`.
2. **Three-valued logic is unchanged.** A null left never decides:
   `null AND false` is `false` and `null OR true` is `true`, so an
   undecided left (true or null for `AND`, false or null for `OR`)
   still evaluates the right operand, and errors there still surface
   (`true AND 1/0` raises).
3. **The left operand is still checked.** A non-boolean left raises the
   same typed error as before; list and path operands convert through
   the one `bool_operand` helper, as they did.
4. **The compiled predicate program follows.** The flat bytecode
   evaluator of [ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)
   gains one instruction, `JumpIfDecided`, emitted between the operands
   of an explicit `AND`/`OR` and before each later conjunct of a
   flattened conjunct chain, with the same rule (it never jumps on
   null), so the guarantee does not depend on how the query spelled the
   conjuncts. Both the per-node and the batch path run the one program loop.
5. **The aggregate-projection evaluator follows.** Outside its discovery
   pass it reads a decided left operand the same way, so the right
   operand's scalar parts are not evaluated there either.
6. **Planner conjunct reordering is untouched.** Splitting a top-level
   `WHERE a AND b` into per-variable conjuncts, or reordering them, is a
   planning choice Cypher never constrained; the guarantee is for a
   guard inside one expression.

## Consequences

- `x = 1 AND 1/x > 0` over `x = 0` answers `false` as on Neo4j.
- An expression whose right operand has a side effect or a cost is
  skipped when the left decides; no operand has a side effect in a
  boolean position, so only errors and time change.
- A right operand that always raises no longer raises when the left
  decides; code relying on that error as a type check on a dead branch
  now succeeds.
