---
type: adr
area: engine
claim: 582a151432bc5544bfe67720eac1e85fe09662f0
date: 2026-12-15
deciders: Relate maintainers
name: 0929-exact-fit-node-property-vectors-at-build
status: accepted
tags:
  - memory
  - storage
title: A node built from a property map holds its property vectors at exact capacity
REFERENCES:
  - "[[adr/0202-graph-floor-memory]]"
  - "[[adr/0617-dense-slot-reservation-ladder]]"
  - "[[adr/0908-node-property-vectors-charge-real-capacity]]"
---

# ADR-0929: A node built from a property map holds its property vectors at exact capacity

## Context

A node's properties are two parallel vectors, key ids and values. The
reservation ladder ([ADR-0617](./0617-dense-slot-reservation-ladder.md))
rounds every vector's capacity up to the next power of two, and the live
account prices that capacity ([ADR-0202](./0202-graph-floor-memory.md),
[ADR-0908](./0908-node-property-vectors-charge-real-capacity.md)). A node
created with 10 properties therefore holds 16 slots in each vector
(4-byte key id plus 32-byte value per slot): 576 bytes, of which 216 (37.5%)
are six dead slots, in a record that a node create
builds once and that most nodes never grow again.

ADR-0908 already made capacity authoritative for the charge and already
sizes checkpoint-restored node vectors exactly; the first growth of an exact
record refits it to the ladder. Node create from a property map is the same
shape (the final count is known when the record is built) and still lands on
the ladder.

## Decision

A node record built from a property map (`CREATE`, bulk create, `MERGE`
create arm) allocates both vectors at exactly the stored property count, as
restore does. Nothing else changes:

- Growth stays on the ladder. The first property added to an exact record
  refits it to the reserved length of the new count; later pushes follow
  the ladder, so a property-by-property `SET` still reallocates once per
  power of two, never once per property.
- The charge is unchanged in form: real capacity (ADR-0908). A node built
  from a map is charged less, by the dead slots it no longer holds. The
  admission estimators keep pricing the reserved length, so a create is
  estimated at or above what it then charges; the first-growth
  under-estimate bound of ADR-0908 applies to these records too.
- Relationship property vectors and label vectors are untouched.

## Alternatives considered

- **Exact fit everywhere, one realloc per `SET` push.** Removes the dead
  slots after growth as well. Rejected: a property-by-property `SET` of n
  properties reallocates n times instead of log n, and the admission
  estimators (reserved-length differences) would under-price every added
  property rather than one per node.
- **Shrink to fit after a `SET` batch.** Needs a batch boundary the record
  does not see; a transient ladder allocation per batch plus a copy. Rejected.
- **Ladder everywhere (status quo).** Keeps the dead slots on every
  created node.

## Consequences

- Created nodes whose property count is not a power of two shrink by the gap
  to the next power of two, 36 bytes per dead slot (a 10-property node:
  360 bytes instead of 576; a 3-property node: 108 instead of 144).
- A node created and then given one more property pays one reallocation to
  the ladder, as a restored node already does.
- `SHOW SETTINGS`, census and `structure_bytes` figures for created graphs
  drop; no API or wire shape changes.
