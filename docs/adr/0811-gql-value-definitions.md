---
type: adr
area: cypher
claim: 049af0f20f4949adb05b5c5bd4b98ab3d241e0e8
date: 2026-12-07
deciders: the maintainers
name: 0811-gql-value-definitions
status: accepted
tags:
  - dialect
title: GQL VALUE definitions behind the `gql-value` gate
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0382-local-callables]]"
  - "[[adr/0719-store-committed-config-file]]"
---

# 0811: GQL VALUE definitions behind the `gql-value` gate

## Context

GQL's value variable definition — `VALUE x = 1, y = x + 1` — is accepted
into the Cypher 25 language but not the pinned openCypher TCK floor, the
window [ADR-0371](./0371-preview-feature-gating.md)'s preview registry
exists for: a query's own named constants at the head of a statement
block, constant across their scope's rows, readable inside aggregating
projections without grouping by them. Before it the only named constant
was the parameter — outside the query, literal-only.

The engine has no query-local constant to extend: `WITH` projects row
variables (grouped inside aggregations, expanded by `*`) and cannot head
every braced body a definition block can; local callables' block
([ADR-0382](./0382-local-callables.md)) names callables, not values.

## Decision

Ship `VALUE` as the listed `gql-value` registry row, gated at the
AST-detector site the local-callables row already uses: one grammar, and
a `VALUE` statement with the opt-in off fails with the authored preview
error.

- **Position**: one or more `VALUE` clauses head a statement block — the
  top level, a braced body (a `CALL` body, a conditional arm, a subquery
  expression), ahead of every clause including `USE`. `VALUE` after any
  clause, or in an unbraced `NEXT` statement, is a syntax error. Each
  clause carries `name = <value expression>` bindings.
- **IR**: definitions ride the query at the stage level — shared by
  `UNION` arms and the `NEXT` chain — and, inside braces, at the
  single-query level, preserving the clause boundary: an initializer
  cannot read a binding of its own clause, a later `VALUE` can, and
  sibling braced arms each carry their own.
- **Evaluation**: once per scope entry against the incoming record.
  Stage-level definitions evaluate once per statement, shared across
  `UNION` arms (a non-deterministic initializer answers the same value in
  every arm); a braced body evaluates its own per entry — per outer row
  for a correlated `CALL`.
- **Scope-constant semantics**: bindings read like parameters from their
  clause to the end of their block, are never implicit grouping keys, and
  `RETURN *` / `WITH *` never expand them — an explicit item, or a
  projection listing them, does.
- **Executor shape**: no new operator or predicate compiler. Bindings
  ride the scope plumbing the `CALL` scope clause already threads and the
  general evaluator; an immutable binding folds into the compiled node
  predicate as a constant, and the row stream between operators is
  unchanged. `EXPLAIN`/`PROFILE` render a `Value` plan node naming the
  bindings.
- **Boundaries**: an initializer may not directly contain an aggregating
  function, and a binding name must be new. The deprecated
  importing-`WITH` subquery call cannot be combined with `VALUE` from
  either side; `CALL { … } IN TRANSACTIONS` cannot sit directly in a
  statement block carrying `VALUE` (inside such a call's inner body is
  fine). `VALUE` may precede a `USE` clause, `USE` may not precede
  `VALUE`; a dynamic `USE` target's arguments are scope-checked like any
  other expression.

The opt-in is the standard three-source union
([ADR-0719](./0719-store-committed-config-file.md)): `RELATE_PREVIEW`,
the `--preview` flag / `OpenOptions.preview`, and the store-committed
`relate.yaml` list. No new knob.

## Alternatives considered

- **Ship unconditionally.** Rejected: the TCK pin is the language floor;
  un-gated syntax widens the floor ahead of the pin.
- **Desugar to a leading `WITH`.** Rejected: a `WITH`-bound name is a row
  variable — grouped inside an aggregation, expanded by `*`; the constant
  semantics is the feature.
- **Wrap braced arms in synthetic correlated subqueries.** Rejected: a
  synthesized `CALL` routes the arm through subquery access checks,
  refusing plain reads on read-only opens.
- **A dedicated executor operator.** Rejected: a definition is a scope
  fact, not a row-streaming step; the existing scope carrier, projection
  and evaluator express it without new machinery.

## Consequences

- Opted-in queries get named in-query constants ahead of the dialect
  floor — not portable to the pinned floor, subject to change while the
  language settles; when the floor moves, the row and its gate are
  removed in the same change.
- The definition-block head is shared with local callables
  ([ADR-0382](./0382-local-callables.md)): a `VALUE` initializer may call
  a local function.
