---
type: adr
area: engine
claim: fcc3a42836397c0fc41db769288f7df2c10ec21c
date: 2026-12-06
deciders: Relate maintainers
name: 0793-eager-clause-boundary
status: accepted
tags:
  - executor
  - streaming
  - correctness
title: Pending writes complete before a graph-reading clause — the eager clause boundary
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0660-clause-consumer-batch-stream-contract]]"
  - "[[adr/0669-in-transactions-batch-pass]]"
  - "[[adr/0748-in-transactions-mixed-bodies-run-per-row]]"
---

# 0793: Pending writes complete before a graph-reading clause

## Context

[ADR-0660](./0660-clause-consumer-batch-stream-contract.md) gave the write
clauses the `pass` disposition: `RowStream::write_barrier` pulls the driving
rows one bounded batch at a time and emits each batch's transformed rows
lazily, so a write clause's writes land as its *consumer* pulls. That is the
right shape for memory — one batch in flight, never the statement's whole
output — but it left the next clause's *read* interleaved with the writer's
remaining batches: a reader dispatched straight over the barrier observes
only the batches pulled so far, not the clause's whole output.

The divergence is real, not hypothetical. A `CREATE`-then-`MERGE` whose
`MERGE` key reaches past the batch boundary (1,024 rows per batch) — the
reported repro, 1,026 distinct keys — misses the second batch's nodes in its
match phase and creates a duplicate: 1,027 nodes where the serial semantics
yield 1,026, a failure under a `NODE KEY` constraint. The same class shows
in `MERGE`-then-`MERGE` (the node count self-heals through match-first, but
the `ON CREATE SET` effects land on the wrong nodes), `SET`-then-`MERGE`
(matching a property the `SET` has not settled yet), a `FOREACH` body whose
`MERGE` reads the outer `CREATE`'s nodes, and a pass projection whose
`COUNT { … }` subquery counts a prefix of the writes.

Neo4j pins the same rule with its Eager operator: a read-after-write at a
clause boundary materializes the write's output before the reader runs.

## Decision

1. **The dispatcher owns one eager boundary.** Before the clause dispatch
   in the clause loop, a stream that still carries pending writes —
   `RowStream::has_pending_writes()`, true exactly for the completing
   source (the write barrier, the `CALL { … } IN TRANSACTIONS` arm) not
   yet run out or stopped — is drained to a held container when the
   upcoming clause reads the graph. Every remaining write batch lands;
   the drained rows are one retained container, charged per
   [ADR-0463](./0463-expression-allocation-budget.md) — a declared
   breaker, refused under the workspace cap like every materializing
   boundary. One rule at the one place Cypher places the semantics:
   between clauses, never inside an arm, so every reader arm (a `MERGE`
   match phase, `SET`/`REMOVE` items, `FOREACH` bodies, pass projections,
   `IN TRANSACTIONS` bodies) and every future arm inherits it.
2. **The reader classification is the canonical vocabulary, not a second
   table.** A clause reads the graph when the planner's per-clause verdict
   (`clause_reads_graph`) answers `Reads` or the procedure `Opaque`, when
   any nested body does (`CALL { … }` bodies, `WHEN`/`ELSE` branches,
   `FOREACH` bodies, expression subqueries — the IR walk), or when any
   expression it carries reads the graph (`Expr::reads_graph` — a pattern
   predicate, a `shortestPath`, an `EXISTS`/`COUNT`/`COLLECT` subquery).
   This is the same evidence the `IN TRANSACTIONS` admission reads
   ([ADR-0748](./0748-in-transactions-mixed-bodies-run-per-row.md)).
3. **Readers over streams with no pending writes keep streaming.** A held
   container, a generator spine and a plain produced sequence are already
   settled; the boundary never drains them, so the
   [ADR-0555](./0555-operators-stream-rows-never-accumulate.md)/[ADR-0660](./0660-clause-consumer-batch-stream-contract.md)
   streaming shapes — an `UNWIND range(…)` feed into `MERGE` holding one
   batch — are unchanged. `MATCH` already drained its input inside its
   arm; the boundary is behavior-neutral for it.
4. **Relate admits what Neo4j refuses.** Neo4j rejects a
   `CALL { … } IN TRANSACTIONS` after a writing clause outright; Relate
   admits the shape and drains when the body reads.

## Consequences

- Every clause that reads the graph sees the fully-written graph of all
  preceding clauses; the reported repro yields one node per distinct key
  and no constraint failure.
- The eager drain is a declared breaker: a reader over more pending rows
  than the workspace cap holds refuses with the typed resource-limit
  error, never a silent hold.
- Write clauses keep the barrier between themselves — `SET` after
  `CREATE` still streams batch by batch; only a *reading* boundary pays
  the hold.
- ADR-0660's `pass` disposition gains a boundary condition, recorded in
  its Later references.

## Later references

- **ADR-0859** widens the boundary from read-after-write to every ordering
  conflict, named by label and property key: a clause that writes what a
  pending read still has to see (a `MERGE`-then-`SET` of its key), that
  writes a name a pending write also writes, or that reads a bound
  entity's state a pending write changes now drains the stream first. A
  stream carries the footprint of all its pending work, reads included,
  and readers or writers of disjoint names keep streaming.
