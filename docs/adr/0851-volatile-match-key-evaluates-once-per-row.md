---
type: adr
area: cypher
claim: b7f3cc810d1d64d603333b60e9a3855362c34a2e
date: 2026-12-09
deciders: Relate maintainers
name: 0851-volatile-match-key-evaluates-once-per-row
status: accepted
tags:
  - correctness
  - pattern-matching
  - planner
title: A statement-volatile key in a MATCH evaluates once per entering row
---

# 0851: A statement-volatile key in a MATCH evaluates once per entering row

## Context

`MATCH (p:Person {id: toInteger(rand() * 1000) + 1})` reads its key in
more than one place: the index lookup that finds the candidates, the
per-candidate property check, and any residual `WHERE`. Each read of a
statement-volatile call (`rand`, `randomUUID`, `uuid`, `timestamp`, the
realtime clock spellings) answers a fresh value, so the key the lookup
served and the key the check compares disagree, and the clause matches
nothing. A bulk load keyed this way created one relationship of about
nine hundred thousand expected.

The reference engine, probed against Neo4j 2026.10 community, evaluates
the key once per entering row when an index serves it (200 of 200 rows
matched) and per scanned row without an index. That second answer makes
the result depend on which plan ran.

## Decision

A statement-volatile key in a `MATCH` evaluates once per entering row,
whatever plan serves the clause. The planner hoists each maximal
volatile, variable-free subexpression of the clause's patterns and
`WHERE` into a `WITH` placed ahead of the clause; the clause reads the
bound name. Every operator then sees an ordinary row-bound value, so the
lookup and the check agree by construction.

Without an index this deliberately differs from the reference engine's
per-scanned-row evaluation: one value per entering row is the
plan-independent answer, and it is the answer the reference engine gives
when an index serves the key.

The pass declines, leaving the clause as written, when a `*` projection
follows in the same query part (the hidden name would be carried into
`RETURN *` or `WITH *`), and when rows enter the part from outside and the
clause leads it (a leading `WITH` would read as an importing `WITH`). A
path pattern that holds a quantified path pattern is left whole (its
interior predicates evaluate once per iteration), and the hoist never
enters a per-element body (a comprehension, quantifier or `reduce` body).
Only variable-free volatile subexpressions hoist: `p.x + rand()` keeps
the mix in place and hoists the bare `rand()`. A `MATCH` carrying a
`SEARCH` clause is left whole, and the pass runs on each stage's top-level
parts only, so a `MATCH` inside a nested body (`CALL { … }`, an
`EXISTS`/`COUNT`/`COLLECT` subquery, `FOREACH`, a `WHEN` branch) keeps
today's behavior.
These are known gaps, not decisions about the semantics.

## Consequences

- A `rand()`-keyed `MATCH` finds its node under an index, without one,
  from a pattern map or a `WHERE` equality, and once per row of an
  `UNWIND`.
- Only statements that contain a volatile call in a `MATCH` change plan
  shape; every other statement is untouched.
- A hoisted key is evaluated eagerly, so a volatile expression that raises
  an error does so even on a branch of a boolean `WHERE` the clause would
  not have reached.
