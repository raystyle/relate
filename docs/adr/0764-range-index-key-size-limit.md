---
type: adr
area: engine
claim: 3b87f5afbd1ab64246faaf4df97aa58c1849d100
date: 2026-12-03
deciders: Relate maintainers
name: 0764-range-index-key-size-limit
status: accepted
tags:
  - index
  - semantics
  - write-path
title: A property value whose range-index key exceeds the 8175-byte cap is rejected at the write boundary
REFERENCES:
  - "[[adr/0040-create-drop-index]]"
  - "[[adr/0172-incremental-constraint-validation]]"
  - "[[adr/0209-batched-global-bulk-writes]]"
  - "[[adr/0210-call-in-transactions-batching]]"
  - "[[adr/0339-property-validation-verdict-walk]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0760-delete-connected-node-check-at-write-boundary]]"
---

# ADR-0764: A property value whose range-index key exceeds the 8175-byte cap is rejected at the write boundary

## Context

Neo4j's native range indexes — and the range indexes that back uniqueness
and key constraints — cap an entry's encoded key at **8175 bytes**:
`DynamicSizeUtil.FIXED_MAX_KEY_VALUE_SIZE_CAP`, the cap the 8192-byte
index page yields after its 17-byte offload header, kept fixed for larger
pages. A property write whose encoded key exceeds the cap is rejected when
the write would add the value to the index, with the `ArgumentError` class
(22NBH): `The property value size: 10011 of element id: … is too large
for the index: idx_… you are trying to add it to. See the Operations
Manual for index limitations.` In practice only a string (or a list of
strings) can cross the cap: every other property shape's key size is
bounded by its own domain. Relate imposed no limit, so a statement Neo4j
refuses — `CREATE (p:Genre {name: reduce(s = '', i IN range(1, 10000) |
s + 'x')})` against a range index on `Genre(name)` — committed here.

## Decision

1. **The cap and the key encoding mirror Neo4j's.** An entry's key size
   is the entity id (8 bytes) plus, per indexed property slot, a type id
   (1 byte) plus the value's key size: a string is `2 + UTF-8 length`; a
   list is `2 + Σ element sizes`, its string elements `2 + UTF-8 length`
   each and its numeric elements 8 bytes each behind the array's single
   number-type token; every other scalar carries its Neo4j static size
   (number `1 + box`, boolean 1, date/local-time 8, time/local-datetime
   12, datetime 16, duration 28, point `3 + dimensions × 8`, UUID 16,
   vector `4 + dimensions × element`). An entry whose size exceeds 8175
   fails the statement.
2. **Only RANGE-kind entries check.** A range index and the range
   backing of a uniqueness/key constraint share the cap. TEXT and
   FULLTEXT indexes are Lucene-backed with their own larger per-term cap,
   and POINT, VECTOR and LOOKUP indexes key no unbounded value shape —
   none of them check.
3. **The check is a write-boundary check.** Every statement and every
   `CALL { … } IN TRANSACTIONS` batch closes it after the property
   defaults land and before the constraint validation, over the same
   redo slice ADR-0172 classifies; the batched bulk write
   ([ADR-0209](./0209-batched-global-bulk-writes.md)), which takes no
   statement boundary, closes it per chunk. An entity is checked when it
   is a member of the index under Neo4j's own membership — a node
   carrying any of a node index's labels (the disjunctive `A|B` form
   included), a relationship whose type is one of a relationship
   index's types — and holds every indexed property: the check reads the
   overlay's final state, so a label added after the property, or the
   property that completes a composite tuple, is caught the same way.
   (The engine's own `A|B` postings are a known gap — a multi-label or
   relationship index materializes none — and the check follows the
   reference engine's membership, not the gap.)
4. **The error carries Neo4j's class and message shape, not its element
   id.** The `ArgumentError` class token leads the payload (the
   nested-class seam the bindings scan, [ADR-0760](./0760-delete-connected-node-check-at-write-boundary.md)'s
   pattern for a boundary error with a Neo4j class), followed by Neo4j's
   sentence with the computed size and the index's name; the element-id
   detail is Neo4j's own rendering and stays out.
5. **No buffering.** The slice's touched ids and the resolved index facts
   are the only state; values are read per entity through the overlay's
   property reads, and the walk stops at the first failing entry
   ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)'s
   discipline — nothing proportional to the check's input is retained).

## Alternatives considered

- **Eager, at each write verb.** Neo4j validates each property write and
  label change as it happens (`IndexTxStateUpdater`), so a later clause
  repairing the value still fails the statement there. Relate's write
  verbs are deliberately infallible — the resolved-SET apply half "cannot
  fail" is a pinned design — so the eager spelling means fallible
  signatures rippling through every write arm. Rejected: the boundary
  trades the repaired-in-one-statement corner (recorded below) for the
  write verbs' shape.
- **At WAL-commit admission.** The ADR-0439 group-admission seam sees
  every commit in one place, but it sits below the overlay: re-deriving
  entity labels and composite tuples from raw ops there rebuilds what the
  overlay already answers. Rejected as parallel machinery.
- **Validating `CREATE INDEX` against existing data.** Neo4j's index
  population validates too — an over-size value already stored puts the
  new index into its FAILED state. Relate has no failed-index lifecycle,
  and creating an index over stored data is not the write path this
  decision governs; unchanged, and a separate finding if the harness
  probes it.

## Consequences

- The parity repro above now fails with the boundary error; a value at or
  under the cap commits unchanged, and the same value on a non-indexed
  property — or under a TEXT index alone — commits too.
- The exact single-property boundary is a UTF-8 length of 8164: 8 + 1 +
  2 + 8164 = 8175. A composite's boundary shifts by its other slots'
  sizes, as on Neo4j.
- A statement that writes an over-size value and repairs it in a later
  clause of the same statement commits here and fails on Neo4j — the one
  known divergence of the boundary timing, accepted with the write-verb
  shape it buys.
- A pre-cap store that already holds an over-size indexed value (written
  before this check existed) fails any later statement whose slice
  touches that entity, even when the statement writes a different
  property: the boundary reads the entity's final index membership. The
  failure surfaces the latent state Neo4j would only have reported when
  an index update re-validated that entry.
- Every write statement pays one index-facts resolution, and the walk is
  entities × range facts — zero when the store holds no range index.
