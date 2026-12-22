---
type: adr
area: engine
claim: f9d089f8e8993c7ca30640ac5e23cbb5af065443
date: 2026-12-09
deciders: Relate maintainers
name: 0859-eager-boundary-named-footprint-conflicts
status: accepted
tags:
  - executor
  - semantics
  - write-path
title: The eager clause boundary drains on any read or write conflict, named by label and key
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0660-clause-consumer-batch-stream-contract]]"
  - "[[adr/0793-eager-clause-boundary]]"
---

# 0859: The eager clause boundary drains on any read or write conflict

## Context

[ADR-0793](./0793-eager-clause-boundary.md) made the clause loop drain a
stream that still carries pending writes before a clause that reads the
graph runs. It covered one ordering hazard — a read after a write — and
kept "write clauses keep the barrier between themselves" as a stated
consequence. Two hazards stayed open, both from
[ADR-0660](./0660-clause-consumer-batch-stream-contract.md)'s `pass`
disposition, which runs every write clause one bounded batch (1,024 rows)
at a time as its consumer pulls:

- **Write after read.** A pending clause's *reads* run lazily too. A
  `MERGE` matches its pattern batch by batch, so a following `SET` of the
  key it matches on rewrites the node before the `MERGE`'s next batch
  looks for it: `UNWIND range(1, 5000) AS x MERGE (m:Zed {name: 'Heat'})
  SET m.name = 'a'` creates five nodes where serial clause order creates
  one. A `CREATE` that reads `m.a`, an expanding `UNWIND [n.x]`, a mapping
  `WITH n.x AS v` and a parked generator all read lazily the same way.
- **Write after write.** Two writes of one name interleave: a first `SET
  t.v = i` over every row and a second write of `t.v` for one early row
  land in batch order, so the second write is overwritten by the first
  clause's later batches.

Reads of a bound entity's *own* state were not covered either: `n.v`,
`n:L`, `keys(n)` read the live entity, so a reader after a pending `SET`
saw only the batches pulled so far, and a `RETURN n` — whose entity
snapshots are refreshed from the store as the projection builds each row
— returned the state its own batch left, not the statement's.

Neo4j answers all three with one Eager operator, placed by a conflict
analysis over the labels and property keys each side reads and writes.

## Decision

1. **Every clause has a named footprint.** One walk over the clause and
   everything nested inside it folds what it reads and writes:
   - *store read* — whether it looks the store up at all: the planner's
     per-clause verdict (a pattern match, a procedure), a graph-reading
     expression, or index and constraint DDL. A created or deleted
     entity changes any lookup, an unconstrained `MERGE (n)` included;
   - *read names* — what any read filters on or observes: a `MERGE`'s
     pattern labels, relationship types and property keys; a property
     access by its key; a label predicate by its labels. Every other
     store lookup, a dynamic property, subscript, map projection, map
     comprehension or an entity-reading builtin (`properties`, `keys`,
     `labels`, `property_exists`, `point`, `startNode`, `endNode` — the
     builtin row carries the flag) reads every name;
   - *creates*, *writes* (the keys and labels a `SET`/`REMOVE` or a
     `MERGE`'s `ON CREATE`/`ON MATCH` items write; a map replacement, a
     `+=` or a `labels()` assignment writes every name) and *deletes*
     (which also writes every name). A writing procedure creates, writes
     and deletes every name.

   Labels, relationship types and keys share one name domain: a label
   and a key spelled alike conflict, which can only add a drain.
2. **A stream carries the footprint of the work its pulls still run.** The
   clause loop notes each clause's footprint on the stream its arm returns
   when that stream is lazy, and the layers that pull a lazy input — the
   write barrier, the mapping `WITH`, the `IN TRANSACTIONS` arm — carry
   their input's footprint forward. A held or stopped stream has none.
   Whenever such a stream that writes entity state is drained — by the
   boundary, by a clause arm that holds its input, or at the end of the
   part — the drain re-reads the rows' bound entities.
3. **The boundary drains on any conflict.** Before a clause runs, the
   stream is drained when its pending footprint conflicts with the
   clause's: either side writes what the other reads (a created or
   deleted entity against a store read, a written name against a read of
   that name — read after write and write after read alike), both write
   one name, or one creates while the other deletes. The drain is
   [ADR-0793](./0793-eager-clause-boundary.md)'s: one retained container,
   charged per [ADR-0463](./0463-expression-allocation-budget.md), and
   it re-reads the rows' bound entities as every drain does, so a row
   pulled in an early batch carries the state the last batch left — the
   label snapshot a `n:L` predicate reads included.
4. **A projection over pending writes settles its rows after the feed.** A
   `RETURN` or `WITH` landing a feed whose pulls still write entity state
   lands its rows first and, once the feed is spent or stopped, refreshes
   them — the `RETURN`'s materializing refresh, the `WITH`'s re-read of
   its bound entities — so `RETURN n LIMIT 1` keeps streaming into the
   page and still returns the statement's final state, and a paging or
   grouping `WITH` carries no snapshot a later batch made stale.

## Alternatives considered

- **Drain before every write over pending work, unnamed.** One rule, but
  it holds the whole input of the most common bulk shapes —
  `UNWIND $rows MERGE (n:P {id: row.id}) SET n.name = row.name`, `CREATE
  (n) SET n.a = 1 SET n.b = 2` — whose clauses touch disjoint names and
  cannot diverge. Rejected: it trades a memory cliff for no correctness.
- **Treat a returned entity variable as an entity read and drain.** Simple,
  but `SET … RETURN n LIMIT 1` would hold every row to answer one; the
  deferred refresh answers the same state while streaming. Rejected.
- **Make every write clause hold its whole input.** Reverts ADR-0660's
  `pass` disposition for every statement to fix the conflicting few.
  Rejected.

## Consequences

- `MERGE` followed by a write of a name its pattern reads, a pending read
  followed by a write of that name, and two writes of one name all run in
  serial clause order; the reported repro creates one node.
- Write clauses over disjoint names keep the barrier between themselves
  and stream batch by batch, as do readers of names no pending write
  touches — [ADR-0793](./0793-eager-clause-boundary.md)'s rule, now
  narrowed by name: a `SET n.x` no longer drains before a `MERGE` that
  never reads `x`.
- A conflicting drain past the workspace cap refuses with the typed
  resource-limit error, the declared-breaker contract.
