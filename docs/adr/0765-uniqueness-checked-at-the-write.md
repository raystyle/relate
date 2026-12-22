---
type: adr
area: engine
claim: 9b69fbbb68129ccfd23c12b8935ce45c795b07c2
date: 2026-12-03
deciders: Relate maintainers
name: 0765-uniqueness-checked-at-the-write
status: accepted
tags:
  - catalog
  - write-path
  - semantics
title: A uniqueness constraint is checked at each write, not at the end of the statement
REFERENCES:
  - "[[adr/0172-incremental-constraint-validation]]"
  - "[[adr/0173-overlay-owned-redo-log-and-scratch-index]]"
  - "[[adr/0184-composite-key-smallest-bucket-probe]]"
  - "[[adr/0185-relationship-equality-postings]]"
  - "[[adr/0210-call-in-transactions-batching]]"
  - "[[adr/0439-commit-time-uniqueness]]"
  - "[[adr/0642-pipelined-bolt-write-batch]]"
  - "[[adr/0760-delete-connected-node-check-at-write-boundary]]"
---

# ADR-0765: A uniqueness constraint is checked at each write, not at the end of the statement

## Context

A `unique` or `key` constraint is enforced by the statement's constraint
validation ([ADR-0172](./0172-incremental-constraint-validation.md),
[ADR-0173](./0173-overlay-owned-redo-log-and-scratch-index.md)), which
runs at the write boundary every statement and every `CALL { … } IN
TRANSACTIONS` batch closes with, over the state the statement's writes
left. A duplicate that a later clause of the same statement removes is
therefore never seen: `CREATE (c:City {name: 'Paris'}) REMOVE c.name`
over an existing `Paris` answered, as did `… SET c.name = 'Rome'`, and
`UNWIND [1, 2] AS i CREATE (c:Person {name: 'zz'}) DETACH DELETE c`
(the second row's create duplicates the first row's node before either
is deleted).

Neo4j checks uniqueness at the write itself: each property write,
label add, or create that gives an entity a constrained tuple fails with
`ConstraintValidationFailed` when another live entity holds that tuple at
that moment, whatever the statement does afterwards. Existence and
property-type constraints stay commit-time checks there, as here. The
opposite move for a different check — the connected-node delete, a
commit-time check in Neo4j — is
[ADR-0760](./0760-delete-connected-node-check-at-write-boundary.md).

## Decision

1. **Uniqueness is checked at the write.** Every write that can give an
   entity a constrained tuple — a node or relationship create, a property
   set to a non-null value, a label a node gains — is followed, inside the
   overlay's one entity-write funnel, by a probe of each uniqueness
   constraint that write reaches: the entity's complete tuple, read on the view right
   after the write, must be held by no other live entity. Earlier writes
   of the statement (earlier clauses, earlier rows of the same clause, and
   earlier statements of the transaction) are visible; later ones are not.
   A removal, a `SET … = null`, a label removal and a delete never
   introduce a tuple and are not checked. An entity's own value never
   conflicts with itself.
2. **One entity's SET change is one write.** The property writes one
   `SET` applies to one entity — consecutive items on the same entity
   (`SET n.k1 = a, n.k2 = b`), a map replace (`SET n = {…}`) or a map
   merge (`SET n += {…}`) — land together, as Neo4j applies them as one
   property change, and are checked once after the last of them. A
   composite tuple may therefore pass through an intermediate duplicate
   inside one such change; items on different entities, and separate
   `SET` clauses, are separate writes.
3. **Recorded at the write, raised at the boundary.** The write
   primitives do not return errors, so the first violation is recorded in
   the scratch's statement state and raised as the first step of the
   write boundary, before the
   [ADR-0760](./0760-delete-connected-node-check-at-write-boundary.md)
   delete check, the property defaults and the constraint validation: the
   write-time failure outranks every commit-time one. No later write
   clears the record, so a later clause cannot repair it. The error is
   the unchanged `UniquenessViolation` (same text, same class), and the
   statement rolls back exactly as before.
4. **One probe.** The write-time check and the boundary validation's
   uniqueness probe are one overlay helper: candidates from the
   constrained property whose committed-plus-scratch equality bucket is
   smallest ([ADR-0184](./0184-composite-key-smallest-bucket-probe.md),
   [ADR-0185](./0185-relationship-equality-postings.md)), each verified
   with `eq_non_null` on every component. A probe is a bucket read, never
   a label scan.
5. **The record rolls back with its writes.** It lives in the
   statement-spanning state, which a failed `CALL { … } IN TRANSACTIONS`
   batch restores ([ADR-0210](./0210-call-in-transactions-batching.md))
   and the pipelined write batch's per-statement rollback puts back
   ([ADR-0642](./0642-pipelined-bolt-write-batch.md)), so a rolled-back
   statement takes its violation with it.
6. **The boundary validation stays.** It still re-checks every constraint
   kind over the statement's slice, rechecks constraints created or
   changed since the scratch last validated, and covers writes that land
   at the boundary itself (graph-type property defaults). A tuple
   duplicated at the end of the statement was duplicated at its last
   introducing write, so the boundary never accepts what the write-time
   check refused.
7. **The constraint set is read once per catalog.** The write scratch
   caches its uniqueness constraints, keyed on a catalog epoch that moves
   on every catalog op, redo drain, batch rebase, restore and statement
   rollback, so a cached set is never served for another catalog. Once a
   scratch knows its catalog holds no uniqueness constraint, a write pays
   one cached read and builds nothing for the check.

## Consequences

- A duplicate a later clause repairs — a `REMOVE`, a `SET` to another
  value or to null, a label removal, a delete — fails the statement as on
  Neo4j; so does a later row duplicating an earlier row's write within
  one clause. A write whose duplicate an earlier clause already deleted or
  changed still succeeds, as before.
- Within one clause, writes on different entities are judged in their
  execution order: swapping two constrained values with
  `SET a.k = b.k, b.k = a.k` fails at the first write; the items one
  `SET` applies to one entity are judged together.
- When a statement both violates uniqueness and fails another check, the
  uniqueness violation is reported first; a later runtime error raised
  before the boundary is still reported in its place, as the statement
  runs to its boundary before the record is raised.
- Each constrained write pays one bucket probe in addition to the
  boundary validation's probe of the touched entity; unconstrained writes
  pay a cached empty-list read.

## Later references

- [ADR-0913](./0913-uniqueness-violation-names-label-and-properties.md): the uniqueness-violation text this ADR pins gains a suffix naming the constraint's label and property keys; the prefix, class and codes are unchanged.
