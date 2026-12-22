---
type: adr
area: cypher
claim: 8288ad7f6084cc0e424fc2ddb3314902e9bc485a
date: 2026-12-11
deciders: Relate maintainers
name: 0895-closed-where-conjuncts-fail-when-the-filter-starts
status: accepted
tags:
  - dialect
  - errors
  - planner
  - semantics
title: A closed WHERE conjunct that must fail fails the statement when its filter starts, as the reference engine does
REFERENCES:
  - "[[adr/0307-bolt-failure-carries-neo4j-status-codes]]"
  - "[[adr/0503-template-keyed-plan-cache]]"
  - "[[adr/0779-number-literal-chain-regroup]]"
---

# ADR-0895: A closed WHERE conjunct that must fail fails the statement when its filter starts

## Context

A constant expression that must fail (`1999 / 0`, `left('Memento', -1)`)
fails the statement in the reference engine even when no row would ever
reach it, once the clause that holds it starts. Relate evaluates it only
when a row does, so the same query answers `[]` in Relate and raises in
the reference:

```cypher
MATCH (n:Person {name:'nobody'}) WHERE 1 <= (1999 / 0) RETURN n
MATCH (n:Person {name:'nobody'}) WHERE left('Memento', -1) = 'x' RETURN n
```

Probed live on Neo4j 2026.11.0 and again on 2026.09.0 (community, Cypher
25, a fresh container, the graph `(:Person {name:'frank'})`): the two
versions answer every probe below identically, and `main` at the time of
writing answers `[]` for each statement the reference rejects, except
where the table says otherwise. The reference judges the closed conjuncts
of a `WHERE` predicate when the filter that owns them starts, before it
reads a row (the probes below show it is the start of the operator, not
the plan: a body that is never entered never raises). [ADR-0779](./0779-number-literal-chain-regroup.md)
already follows that pass for the one fold whose *value* is visible
(the regrouped product of number literals); this is the fold whose
*error* is visible.

What the reference raises before any row, with no row needed:

| Probe (an existing label, no matching row) | Reference | Relate on `main` |
| --- | --- | --- |
| `WHERE 1 <= 1999/0`, `(1/0) IS NULL`, `abs(1/0) = 1`, `1 % 0 = 0` | 22012 division by zero | `[]` |
| `WHERE 9223372036854775807 + 1 > 0`, `toInteger('99999999999999999999') = 1` | 22003 out of range | `[]` |
| `WHERE left('Memento', -1) = 'x'`, `right('abc', -1)`, `substring('abc', -1)`, `size(range(1,5,0)) > 0` | 22N38 invalid argument | `[]` |
| `WHERE reverse(1) IN ['x']`, `size(1) > 0`, `toUpper(1) = 'A'` | 22N01 / 22N27 invalid type | `[]` |
| `WHERE datetime({timezone:'Nope/Zone'}) IS NOT NULL`, `date('bad')` | 22000 / 22007 | `[]` / the same error |
| `WHERE 1999 / $z`, `$z` bound to `0` | 22012: a parameter is a plan-time constant | `[]` |
| `WHERE n.name = 'x' AND 1/0 > 0`, `n.f AND 1/0 = 1`, `true AND 1/0 > 0`, `false OR 1/0 > 0`, `null AND 1/0 > 0` | 22012: the closed conjunct is judged on its own | `[]` |
| `WITH n WHERE 1/0 > 0` after a `MATCH` that finds nothing, a `WHERE 1/0 > 0` in each `UNION` arm, `[x IN [1,2] WHERE 1/0 > x]` in a `WHERE` | 22012 | `[]` (a `UNION` arm: its rows) |
| `OPTIONAL MATCH (n) WHERE 1/0 > 0` as the first clause | 22012 | one row, no error |
| `WHERE CASE WHEN true THEN 1/0 ELSE 1 END > 0`, `coalesce(null, 1/0) > 0` | 22012: the taken branch is evaluated | `[]` |

What it does **not** raise: a constant boolean decides the operator
before its other side is judged (`false AND 1/0 > 0`, `(1/0 > 0) AND
false`, `NOT true AND …`, `true OR 1/0 > 0`, `1/0 > 0 OR true`); an
untaken branch (`CASE WHEN false THEN 1/0 …`, `coalesce(1, 1/0)`); a
value that is not an error (`1 / 0.0`, `sqrt(-1)`, `toInteger('x')`,
`[1,2][5]`); a projection or other clause (`RETURN 1/0` over no rows,
`WITH 1/0`, `ORDER BY 1/0`, `SET n.v = 1/0`, an inline `{age: 1/0}`, a
body that is never entered). A subquery body, `EXISTS { MATCH (m:Person)
WHERE 1/0 > 0 }`, `CALL { … WHERE 1/0 > 0 … }`, or an `OPTIONAL MATCH`
that follows a `MATCH` which found no row, raises only once an outer row
enters it: with an outer row the reference and Relate both raise. A
`LIMIT 1/0` and `SKIP 1/0` are rejected by both engines already.

Not a rule, and not copied: a *non-closed* predicate that holds a
failing constant folds in some spellings and not others (`n.a > 1/0`
raises, `n.a = 1/0`, `n.a <> 1/0`, `n.a + 1/0 > 0` and `n.name > 1/0`
over an existing key do not), and a source the planner proves empty (an absent label, `UNWIND []`) is
never started, so nothing raises. That boundary is the reference planner's
choice of seek, range and scan, which Relate does not share; chasing it
would trade the divergence for one in the other direction.

Relate's own pins constrain the choice. The extension corpus
(`Rel83156GapReport`, "coalesce() and AND/OR evaluate left to right and
short-circuit") pins runtime short-circuit forms such as `UNWIND [false]
AS b WITH b WHERE b AND (1 / 0 = 1)` and `MATCH (n:P) WHERE n.f AND 1 / 0
= 1` as empty answers. Those are not reference-verified; on the reference
both raise 22012, while their `OR` twins (`b OR (1/0 = 1)`, `n.t OR 1/0 =
1`) and the pure runtime forms (`RETURN b AND (1/0 = 1)`, `coalesce(u,
1/0)`) answer as pinned. The openCypher TCK scenarios found for
division by zero and out-of-range arguments all carry a row (`CREATE (n
{p: 1 / 0})`, `RETURN left('abcd', -1)`) and are unaffected.

## Decision

1. **The unit is the closed conjunct.** A top-level conjunct of a
   `MATCH`, `OPTIONAL MATCH` or `WITH … WHERE` predicate (the predicate
   split on `AND`) that names no variable, no aggregate, no subquery and
   no non-deterministic function is *closed*. A closed conjunct is
   evaluated once when the filter that owns it starts, before that filter
   reads its first input row, and an error it raises fails the statement.
   For a pattern's own `WHERE` that is before any row; for a subquery body
   or an `OPTIONAL MATCH` that follows other clauses it is when the body is
   entered, so a body no outer row reaches raises nothing. A plain `MATCH`
   and a `WITH … WHERE` start whether or not an earlier clause produced a
   row (the reference raises for `MATCH (a:Person {name:'nobody'}) MATCH (m)
   WHERE 1/0 > 0`), so the clause loop judges them when the part is
   entered, ahead of the clauses' own rows, and every executor route that
   runs the clause (fused chains included) is covered by the one check.
2. **Constant booleans decide first.** Before a conjunct is judged, a
   constant `false` or `true` operand of `AND`/`OR` and a constant `NOT`
   are simplified (`false AND x` is `false`, `true OR x` is `true`,
   `true AND x` is `x`, `false OR x` is `x`), so the "does not raise" rows
   above hold; `null` decides nothing. The same holds for a closed conjunct
   that *evaluates* to `false` (`NOT true`, `1 > 2`): it decides the
   conjunction in either operand order, as the reference does (probed on
   2026.09: `1 > 2 AND 1/0 > 0`, `1/0 > 0 AND 1 > 2` and `NOT true AND 1/0
   > 0` all answer no rows). `CASE` and `coalesce` evaluate with the
   engine's evaluator, so only the taken branch / the first non-null
   argument is evaluated.
3. **The evaluation point is execution, not planning.** The conjunct is
   evaluated after the parameters are bound, when the operator starts, so a
   conjunct that names a parameter (`1999 / $z`) folds with that
   execution's value and the template-keyed plan cache
   ([ADR-0503](./0503-template-keyed-plan-cache.md)) still shares one plan
   across parameter values. The value is kept for the rest of the
   execution, so a body that starts once per outer row evaluates the
   conjunct once.
4. **One evaluator, one error.** The fold calls the same evaluator that
   judges the conjunct per row, so the class, text and status pair are the
   ones the statement already raises with a row
   ([ADR-0307](./0307-bolt-failure-carries-neo4j-status-codes.md)). No new
   error text. A closed conjunct that evaluates to `false` or `null`
   leaves the statement answering as before: no row. A conjunct that names
   an aggregate is not closed (a `WITH … WHERE count(*) > 2` reads the
   group). An argument of the wrong type (`reverse(1) IN ['x']`) is an
   error like any other: the reference raises it when the filter starts
   (probed on 2026.09), so Relate does too.
5. **Nothing else is evaluated early.** Projections, `ORDER BY`, `SET`,
   property maps and every non-closed subexpression keep lazy evaluation,
   as in the reference.
6. **Known remaining divergence.** Where the reference proves a source
   empty before any filter starts (an absent label or key, `UNWIND []`),
   Relate has no such proof and would raise for a closed conjunct on that
   source. That direction of the divergence is accepted, not copied.
   A filter a closed `false` conjunct kills beside other conjuncts runs
   as `WHERE false`, so a row reaching `1/0 > 0 AND 1 > 2` answers no
   rows, as the reference does, instead of raising per row. The one
   exception: an `OPTIONAL MATCH` that follows other clauses judges its
   closed conjuncts when an outer row enters it, and a row that then
   reaches it still evaluates left to right.

## Alternatives considered

- **Keep lazy evaluation and document the divergence.** Free and with no
  new rule, and defensible: nothing in the openCypher text requires a
  plan-time error. Rejected as the recommendation because the divergence is
  reached by ordinary typos (`WHERE x > 1/0`), is deterministic in the
  reference, and keeps showing up in differential testing.
- **Mirror the reference planner's fold exactly, non-closed forms
  included.** Rejected: its boundary depends on the planner's seek and
  range choices and on schema and statistics (above), so no Relate rule
  could match it and each guess would raise where the reference answers.
- **Fold at plan time.** Rejected: the reference does not (a body no row
  enters never raises), a parameter's value is not known to a cached plan,
  and a plan-time error would fire for sources the executor never starts.

## Consequences

- Statements the reference rejects at plan time are rejected without
  needing a row; a statement whose closed conjunct does not fail is
  unchanged, and so is every statement without a closed conjunct.
- Extension-corpus pins to re-author in the harness repository, not here:
  the `AND` forms of `Rel83156GapReport` with a closed right operand
  (`WITH b WHERE b AND (1 / 0 = 1)` and `MATCH (n:P) WHERE n.f AND 1 / 0
  = 1`, plus any sibling of that shape) expect `[]` and would expect the
  `/ by zero` rejection, as the reference gives; the `OR` forms, the
  projection forms and every `coalesce`/`CASE` pin stand.
- Cost: one evaluation per closed conjunct per execution, at operator
  start; a conjunct that evaluates to `false` makes the filter trivially
  empty, which a later change may exploit but this one does not require.
- The `PROFILE` plan-shape pins that cover filters are untouched: the fold
  removes no operator and adds none.
- Implementation, once ruled: the planner marks closed conjuncts on the
  filter that owns them and the executor evaluates them at operator start;
  tests are one differential case per row of the table above plus the
  "does not raise" rows, a subquery-body case (raises only with an outer
  row), and a plan-cache test that one plan serves `$z = 1` and `$z = 0`.
