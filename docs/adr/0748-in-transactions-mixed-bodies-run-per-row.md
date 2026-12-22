---
type: adr
area: engine
claim: d3c007ed0e75477d0d1e0adc26ba189bd6a4f6eb
date: 2026-12-01
deciders: Relate maintainers
name: 0748-in-transactions-mixed-bodies-run-per-row
status: accepted
tags:
  - executor
  - semantics
  - transactions
title: CALL { … } IN TRANSACTIONS — a body mixing graph reads and writes runs per row
REFERENCES:
  - "[[adr/0210-call-in-transactions-batching]]"
  - "[[adr/0395-nested-evaluation-budget]]"
  - "[[adr/0669-in-transactions-batch-pass]]"
  - "[[adr/0670-nested-eval-budget-one-million]]"
  - "[[adr/0685-pattern-comprehension-is-a-collect-subquery]]"
---

# 0748: CALL { … } IN TRANSACTIONS — a body mixing graph reads and writes runs per row

## Context

ADR-0669 gave an `IN TRANSACTIONS` body the **batch pass**: one
clause-engine crossing over the batch's seed rows, one nested-budget tick
per batch, for a body that is a single flat non-projecting part free of
`WITH` and schema/admin DDL. The pass deliberately gave up Neo4j's
per-row interleaving: the clause engine runs clause-by-clause over the
batch (pipeline order), where Neo4j's nested loop lets execution *j* see
executions < *j*'s writes.

The divergence is two-directional, and both directions are user-visible
at the default batch size (`OF 1000`, ADR-0210):

- a read **before** a write sees no other execution's writes —
  `UNWIND [1, 2, 3] AS i CALL () { MATCH (n) CREATE (:B) } IN
  TRANSACTIONS` creates 3 B nodes (every execution's `MATCH` sees only
  the pre-batch graph), where Neo4j creates 7 (1+2+4: execution *j*
  matches every node the earlier executions created);
- a read **after** a write sees **later** executions' writes too — row
  1's `MATCH` sees row 2's `CREATE` from the same batch, where Neo4j's
  row 1 sees nothing of row 2.

Neo4j's acceptance scenarios for exactly the first shape ("subquery
executions should observe writes done in previous executions") pin
`+nodes 7`, and the followed-by-match variant `count(n) = 8` per row —
a parity gap the language contract measures. At `OF 1 ROW` the two
paths coincide (single-row batches), so the gap is a function of a
batch size the caller did not name.

## Decision

The batch-pass admission narrows: a body whose graph reads and graph
writes sit at **different clause positions** — or that carries a
**procedure call** — takes the per-row path (one nested
statement-engine invocation per row, the pre-ADR-0669 behavior for
that body). Every execution then observes the writes of the earlier
executions of its batch and nothing of the later ones, exactly as
Neo4j's nested loop.

The evidence is one fold over the body's whole tree — nested
`CALL { … }` bodies, `WHEN`/`ELSE` branches, `FOREACH` bodies and
expression subqueries included (`relate_ir::walk_query`'s full
descent) — attributed to **clause positions**, the slots of the body's
one flat part:

- a **graph read** is a `MATCH` clause, a `MERGE`'s pattern, or a
  graph-reading expression: a pattern predicate, an expression
  `shortestPath`, an `EXISTS`/`COUNT`/`COLLECT` subquery (a pattern
  comprehension lowers to `COLLECT`, ADR-0685) — exactly the
  scope-bearing expression variants;
- a **graph write** is any clause the executor's canonical per-clause
  mutation answer (`mutates_store`: the planner's `clause_writes_store`
  table plus the procedure registry's writes flag for `CALL`) answers
  true (`CREATE`, `MERGE`, `SET`, `DELETE`, `REMOVE`, `FOREACH`;
  `LOAD CSV` never — it reads a file);
- a **procedure `CALL`** anywhere in the body takes the per-row path
  outright: whether a procedure writes is the registry's fact (the
  canonical classifier above applies it), but whether it reads is not
  knowable from the IR, so the clause is opaque to the read half of
  the classifier.

**The position rule.** The divergence is a read at clause position *k*
and a write at position *j ≠ k*: the pass runs clause *k* for every
row of the batch before clause *k+1* starts, where Neo4j's nested loop
finishes each row's whole body first — so a read before a write misses
the earlier rows' writes, and a read after one sees the later rows'
too. A read and a write at the **same** position are coincident — the
clause processes rows sequentially on both paths (the within-clause
rule ADR-0669 records and its `MERGE` tests pin) — which is what keeps
a lone `MERGE` (its pattern read and its create write in one clause)
on the pass. A `MERGE`'s pattern read is real: after an earlier write
clause it observes that clause's writes from every row of the batch on
the pass, where Neo4j gives it only the earlier rows' —
`CREATE (:Y {v: id}) MERGE (m:Y {v: id + 1})` over two rows in one
batch answers 3 nodes on the pass and 4 in Neo4j — so a
`MERGE`-after-write body runs per row. Everything a nested body
contributes (a `CALL { … }` body, a `WHEN` branch, a `FOREACH` list,
an expression subquery) runs inside its hosting clause's own per-row
execution, so its evidence lands on that clause's position: a nested
body mixing reads and writes is internally per-row and never excludes
the outer body by itself. A graph-reading **expression** is never
coincident with a write, not even the write in its own clause: the
batch crossing evaluates a clause's expressions for every row before
its writes land — a lone `CREATE` whose property map holds a pattern
comprehension answers `[0, 0]` on the pass where Neo4j answers
`[0, 1]` (measured) — so any body pairing a graph-reading expression
with any write runs per-row.

Everything else about ADR-0669's admission is unchanged: a single flat
part, no `NEXT` stage, non-projecting, no `WITH`, no schema/admin DDL —
each exclusion its own named predicate, with the `WITH`/DDL leg reading
only the body's own clauses (a nested `WITH` re-attaches scope inside
its own per-row driver, so it excludes nothing) where the parity fold
descends the whole tree.
Write-only bodies — the `CALL (row) { CREATE … }` bulk-load shape the
per-commit WAL payload cap's remedy names, the `MERGE` upsert, and the
scope-clause bulk delete `MATCH (n:Big) CALL (n) { DETACH DELETE n }`
(whose `MATCH` is the outer statement's, outside the body) — keep the
one-crossing batch pass and its one-tick-per-batch budget counting. (A
read-only non-projecting body is not expressible: a `CALL` body must
conclude with `RETURN` or an update, and `RETURN` makes it projecting
and per-row.) Batch boundaries, per-batch commits, rollback, `ON
ERROR` and `REPORT STATUS` (ADR-0210) are untouched — both producers
already run inside the same per-batch attempt.

A mixed body reverts to ADR-0395's per-row nested-budget counting (one
tick per row per UNION part), which ADR-0670's 1 000 000-pass budget
covers to the same row counts the write-only shapes reach through
per-batch ticks.

## Alternatives considered

- **Keep the pass, document the divergence** (ADR-0669's recorded
  remedy: a caller needing per-row observation runs smaller batches) —
  rejected: the acceptance scenarios pin the default-batch behavior as
  the contract, and the divergence is semantic, not a performance
  trade: the same statement answers differently at `OF 1000` than at
  `OF 1`.
- **Per-row visibility seam inside the batch pass** — loop one
  `execute_query_seeded` crossing per row inside `pass_batch_rows`,
  skipping the per-row path's scope-import and merge machinery —
  rejected: for a mixed body it costs the same per-row ticks and
  per-row clause-engine invocations the per-row path costs (the merge
  machinery it skips is one `outer.clone()` for a non-projecting
  body), while adding a third runtime mode inside the pass; the
  existing per-row producer already exists and is correct.
- **Position-unaware fold** — any graph read plus any graph write, no
  clause positions (this ADR's first shape) — rejected: it classifies
  a lone `MERGE` as mixed (its pattern reads, its create writes) and
  pushes every `MERGE`-upsert bulk load off the pass for nothing —
  the read and the write share one clause position and are coincident.
  It also missed a real divergence class: a `MERGE` after an earlier
  write clause, whose pattern read observes that clause's writes
  (`CREATE (:Y {v: id}) MERGE (m:Y {v: id + 1})` over two rows in one
  batch: 3 nodes on the pass, 4 in Neo4j — found by review on the
  first shape). Its expression treatment — any graph-reading
  expression beside any write interleaves — was right all along (the
  measurement above). The position rule over clause-verdict reads is
  the admission's design.
- **Registry-aware procedure classification** — consult the procedure
  registry's writes flag to keep write-procedure bodies on the pass —
  rejected: the writes flag settles only the writes half (the canonical
  body-writes classifier already applies it); whether a procedure
  *reads* is not a registry fact at all, so any procedure call stays
  per-row regardless, and a write-procedure bulk load through `CALL
  { … } IN TRANSACTIONS` is an exotic shape either way.

## Consequences

- Neo4j parity within a batch: execution *j* observes earlier
  executions' writes, and not later ones', at every batch size — the
  acceptance scenarios for the match-and-create shape pass (`+nodes 7`,
  followed-by-match `count 8` per row).
- The two ADR-0669 pins of batch-as-a-unit semantics flip to the
  per-row answers: a read after a write no longer sees later rows'
  writes, and a graph-reading expression inside a write clause counts
  per-row state — both re-pinned here to Neo4j's answers.
- Write-only bulk loads — `CALL (row) { CREATE … }`, the `MERGE`
  upsert (its pattern read and its create write share one clause
  position: coincident, the position rule) — keep the one-crossing
  batch pass and its bulk speed (pinned by plan-detail assertions: the
  strategy stays `batch pass`). A `MERGE` after an earlier write
  clause runs per row — its pattern read observes that clause's
  writes, the divergence class the position rule exists for. The
  read-write bulk shape ADR-0669 named (`MATCH anchor CALL (a) {
  MATCH target CREATE rel }`) now runs per-row — the price of parity,
  measured against the write-only shapes the payload-cap remedy
  actually names. A body carrying a procedure call, mixed or not, runs
  per-row.
- The nested-evaluation budget: mixed bodies tick per row again
  (ADR-0395's original rule), so a mixed body's row ceiling is the
  budget itself — 1 000 000 passes per statement at one UNION part —
  with no `OF n ROWS` relief on the tick count (the batch size still
  bounds WAL payload and live memory per batch, ADR-0210). Write-only
  bodies keep per-batch ticks, so the same `OF n ROWS` statement form
  scales past that ceiling; a mixed body past it must split into
  separate top-level statements, like any other budget-bound shape.
- The plan-time strategy detail on the `CallSubquery` operator
  (`batch pass` / `per-row`) names the parity rule too — `EXPLAIN`
  shows which path a body takes before any row runs.
- Reads after the call still observe every batch's committed writes
  across batch boundaries (ADR-0210's per-batch commits) — unchanged.
