---
type: adr
area: cli
claim: 8d6619a84b6a412f9b48fc152d9b705cc51081f9
date: 2026-12-22
deciders: Relate maintainers
name: 1009-safe-mode-whole-store-write-follows-data-flow
status: accepted
tags:
  - agents
  - planner
  - security
title: Safe mode's whole-store write rule follows data flow, not statement shape
REFERENCES:
  - "[[adr/0477-safe-mode]]"
  - "[[adr/0849-safe-mode-refuses-whole-store-write]]"
---

# 1009: Safe mode's whole-store write rule follows data flow, not statement shape

## Context

[ADR-0849](./0849-safe-mode-refuses-whole-store-write.md) refuses a write that
selects every node by recognising one clause sequence: a bare `MATCH (n)`
directly followed by `DELETE`/`SET`/`REMOVE` of `n`. Its goal stands; its
mechanism does not. A shape rule sees spelling, and the same write has many
spellings: of 105 variants that write a small fixture's whole store, 49 pass —
`MATCH (n) WITH n DELETE n`, `WITH collect(n) AS ns UNWIND ns AS m DELETE m`, the
write inside `CALL { WITH n … }` or `FOREACH`, `WHERE true`, and every
relationship form — ordinary agent idioms, not attacks. The safe-mode matrix
test pins the 49 as a shrink-only `bypass` class.

## Decision

The whole-store write rule stays one row of the [ADR-0477](./0477-safe-mode.md) guardrail registry
and keeps its goal; its check becomes a **provenance analysis**: a write is
refused when the entities it targets can derive from an un-narrowed scan,
through any chain of clauses and expressions.

**Where it runs.** In the planner's clause-level semantic validation over the
lowered statement, before any rewrite. That pass already threads one binding
environment through every scope the rule must follow — `WITH` replacement and
`*`, aliases, `UNWIND` element kinds, `CALL` imports and exports, `UNION` arms,
`FOREACH`, subquery expressions, `NEXT` stages — so provenance is one more fact
on each environment entry, not a second scope model. The front-end validator
over the parser tree would need that model rebuilt beside the planner's; the
logical plan after rewrites would tie the verdict to optimisations and store
statistics. The refusal is still
raised before anything executes; the plan-only waiver (`EXPLAIN`,
classification) is unchanged.

**The lattice.** Every name and expression that can hold a node, relationship,
path, or a list or map containing one carries `narrowed`, `unknown` or `whole`,
ordered in that sequence; combining sources takes the worst.

- A pattern element of a `MATCH` or `OPTIONAL MATCH` is `whole` unless a
  narrowing (below) applies to it.
- Aliasing, `WITH *`, `DISTINCT`, `ORDER BY`, `SKIP`, grouping keys, row
  multiplication (`UNWIND [1]`, a second pattern) and `OPTIONAL MATCH`
  re-binding keep it. `collect`, list and map literals, `UNWIND`, `FOREACH`,
  indexing, slicing, `head`/`last`, `CASE`, `coalesce`, `nodes`/`startNode`
  and path construction carry it from operand to result.
- A later narrowing on the name (a `WITH … WHERE`, a later `MATCH` constraining
  it, a list comprehension's `WHERE`) lowers it to `narrowed`. A `LIMIT` on a
  projection it passes through lowers it too, as [ADR-0849](./0849-safe-mode-refuses-whole-store-write.md) already allowed.
- `unknown` is what the analysis cannot see into: a dynamic label or type
  `$(…)`, an entity yielded by a procedure, a function the analysis does not
  model.

A `DELETE`, `DETACH DELETE`, `SET` (including `MERGE … ON MATCH/ON CREATE SET`
over a bound entity) or `REMOVE` whose target is not `narrowed` is refused, at
any nesting depth; one refusing `UNION` arm refuses the statement. **`unknown`
refuses.** Safe mode is opt-in and the operator chose policy over
permissiveness; the existing unique-key exemption already fails closed on what
it cannot read; and an `unknown` source is cheap to narrow (below).

**What narrows.** The existing exemption vocabulary, defined once from the
unique-key lookup exemption's parts (its required-label walk, its
self-reference disqualifier) and moved to the lowered statement with the
unique-key exemption reading the moved copy — never a second table:

- a positive label requirement: a label, a conjunction, or a disjunction of
  static labels (`:P`, `:P&Q`, `:P|Q`); negation (`:!P`) and `%` do not narrow;
- a property map, or a predicate reading a property of the element against a
  value not derived from the element, in any polarity, null tests included;
- equality or `IN` on `id(e)`/`elementId(e)`; a range over identities does not;
- a relationship type or property predicate; within one connected pattern,
  every element is narrowed when any element is (`MATCH (a:P)--(b)` narrows `b`).

A predicate that reads no property, label or relationship of the element
(`true`, `NOT false`, `$flag`, `n IS NOT NULL`) does not narrow. `AND` narrows
when one conjunct does; `OR` narrows when every arm does and no two arms are a
complementary pair (`x IS NULL`/`x IS NOT NULL`, `c`/`NOT c`). Tautology
detection stops there: this is a guardrail against agent-typical shapes, not a
prover, and `n.x > 0 OR n.x <= 0 OR n.x IS NULL` still passes.

**Parameters.** The verdict is a function of the statement text and the
store's constraint set only, never of parameter values, so a cached plan's
verdict holds for every binding (the plan cache already re-validates safe-mode
plans when constraints change). A parameter counts by its role: `WHERE n.k =
$v` narrows, `LIMIT $k` bounds, `WHERE $all OR n.k = 1` does not narrow, and
`MATCH (n:$($labels))` is `unknown` — an empty list would match every node.

**Error.** Unchanged: `SafeModeViolation`, raised as the semantic error
[ADR-0477](./0477-safe-mode.md) §3 records, every surface's mapping and code as today. The message
keeps the [ADR-0477](./0477-safe-mode.md) template; its shape slot names the written variable and
the source it derives from, and the remedy slot names the narrowing to add.
Error-precedence order of the registry rows is unchanged, so a statement
another rule refuses today keeps that rule's message.

## Alternatives considered

- **Keep the shape rule and add patterns.** Rejected: each pattern is one more
  spelling; the list never closes.
- **Data flow in the front-end validator.** Rejected: a second scope model
  beside the planner's binding pass; two would drift.
- **Data flow over the rewritten logical plan.** Rejected: the verdict would
  move with optimisations and store statistics.
- **A runtime row-count cap on writes.** Rejected, as in [ADR-0849](./0849-safe-mode-refuses-whole-store-write.md): it needs
  store size and decides after work has started.

## Consequences

- Behaviour change under safe mode only, called out for that reason. Newly
  refused legitimate statements, with their remedy (the escape stays: open
  without `--safe`): `MATCH (n) WITH collect(n) AS l DETACH DELETE l[0]` (one
  node; indexing does not narrow) and `MATCH (n) WHERE id(n) >= 1000 DETACH
  DELETE n` (id-range batching) — narrow the `MATCH` or use `LIMIT`; `MATCH
  (n)-[]-() DETACH DELETE n` (an untyped, unfiltered relationship no longer
  narrows, tightening [ADR-0849](./0849-safe-mode-refuses-whole-store-write.md)'s exemption) — type the relationship; `MATCH
  (n:!Archived) SET n.seen = true` — name labels; `MATCH ()-[r]->() SET
  r.weight = 1` (relationship writes are now covered, as [ADR-0849](./0849-safe-mode-refuses-whole-store-write.md) anticipated)
  — add a type or predicate; `CALL db.index.fulltext.queryNodes('notes',
  'draft') YIELD node DETACH DELETE node` and `MATCH (n:$($label)) DELETE n`
  (`unknown`) — add `WHERE node:Note` to the `YIELD`, or a static label.
- Admitted by design, though they write every node of a store whose data
  happens to fit: `MATCH (n:P)`, `(n:P|Q)`, `(n {name: 'a'})`, `WITH n WHERE
  n.x IS NULL`, `WITH n LIMIT 1000000`. The rule sees neither data nor store
  size; [ADR-0849](./0849-safe-mode-refuses-whole-store-write.md) made the same choice.
- `CREATE`/`MERGE` of new elements anchored on whole-store entities stays out
  of scope: it adds, it does not destroy.
- Verification: the safe-mode matrix's 49 `bypass` rows are resolved — 43
  become `refuse`; six become `allow` with the safe-off answer (the five above
  and `EXPLAIN MATCH (n) DETACH DELETE n`, under the plan-only waiver every
  guardrail shares) — and the bypass ratchet drops to 0. The on/off invariance
  check still shows no answer difference for any statement safe mode admits,
  and each rule still refuses something. Plans, `PROFILE` output and the TCK
  (run with safe mode off) are unchanged.
- [ADR-0849](./0849-safe-mode-refuses-whole-store-write.md) gains a **Later references** note when this lands; the CLI, Bolt
  and Rust specs restate the rule as a data-flow rule.
