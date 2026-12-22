---
type: adr
area: engine
claim: 483230115e9d03f9be653aa1b85cd61c72582d27
date: 2026-12-22
deciders: Relate maintainers
name: 1007-remove-triple-payload-and-compact-live-rel
status: accepted
tags:
  - memory
  - storage
title: Remove Payload::Triple and redundant LiveRel::type_name
REFERENCES:
  - "[[adr/0033-compact-live-records-typed-csr]]"
  - "[[adr/0687-plan-cache-token-footprint-invalidation]]"
  - "[[adr/0909-packed-row-property-records]]"
---

# 1007. Remove `Payload::Triple` and redundant `LiveRel::type_name`

## Context

[ADR-0033](./0033-compact-live-records-typed-csr.md) (point 3) introduced a
specialized `Payload::Triple { id: Arc<str>, amount: Value, ts: i64 }` variant
on `LiveRel` for relationships whose property map had the exact shape
`{id: STRING, amount: NUMBER, ts: INTEGER}`, falling back to `Payload::Other`
for every other property map. Separately, `LiveRel` also cached a redundant
`type_name: Arc<str>` alongside `type_id: RelTypeId`.

That design now has two defects:

1. **Correctness bug on uninterned keys.** `Payload::from_map` and
   `Payload::from_map_ref` construct `Payload::Triple` without interning `"id"`,
   `"amount"`, or `"ts"` in the property-key dictionary. When no other node or
   relationship has interned those names, plan-time token resolution resolves
   them to `Token::Absent`, causing property reads, `WHERE` filters,
   aggregations, and relationship indexes over `{id, amount, ts}` relationships
   to observe `null` / empty results.
2. **Memory overhead on every relationship.** Since
   [ADR-0909](./0909-packed-row-property-records.md), `CompactProps` is a single
   16 B `Box<[u8]>` handle to an exact-size packed property record (0 heap bytes
   when empty). Keeping `Payload::Triple` inside the `Payload<CompactProps>`
   enum forces every `LiveRel` — including property-less relationships — to
   carry a 64 B inline payload reservation plus discriminant and alignment
   padding, and prevents `Chain<LiveRel>` from using `Box<[u8]>`'s non-null
   pointer niche. Together with the redundant 16 B `type_name: Arc<str>`, every
   MVCC relationship slot (`Option<Chain<LiveRel>>` / `Ver<LiveRel>`) occupies
   128 B on 64-bit targets.

## Decision

Supersede point 3 of [ADR-0033](./0033-compact-live-records-typed-csr.md):

1. **Remove `Payload::Triple` (`store/payload.rs`).** Relationships store their
   properties directly in `CompactProps` (the same
   [ADR-0909](./0909-packed-row-property-records.md) packed property record
   nodes already use). Every property key on a relationship is interned uniformly
   at creation and restore, eliminating the uninterned-key read bug and removing
   all `Triple`-specific branches from property counts, constraint keys, heap
   census, and memory accounting.
2. **Remove redundant `type_name: Arc<str>` from `LiveRel`.** `LiveRel` holds
   `{ start: NodeId, end: NodeId, type_id: RelTypeId, props: CompactProps }`
   (40 B on 64-bit targets). Callers that need the type name read it from the
   interner's lock-free dictionary via `interner.rel_type_name(type_id)` or
   `interner.rel_type_name_arc(type_id)`. `Chain<LiveRel>` now uses
   `CompactProps`'s non-null pointer niche (48 B), shrinking the MVCC
   relationship slot (`Option<Chain<LiveRel>>` and `Ver<LiveRel>`) from 128 B
   to 56 B.
3. **Align relationship property memory accounting with ADR-0909.** Relationship
   property heap is charged at `CompactProps::record_len()` for live records and
   `Interner::peek_record_len(...)` for admission estimates, replacing the old
   two-vector `prop_vec_heap` + `PayloadForm` model so the admission estimate
   matches the live charge by construction.
4. **Uniform changed-token reporting.** Removing `id`, `amount`, or `ts` from a
   `{id, amount, ts}` relationship now reports the removed key's `PropKeyId` in
   the changed-token set
   ([ADR-0687](./0687-plan-cache-token-footprint-invalidation.md)), consistent
   with every other property key.

## Alternatives considered

- **Intern `"id"`, `"amount"`, and `"ts"` when constructing `Payload::Triple`.**
  Fixes the correctness bug, but retains the 64 B inline payload tax on every
  relationship, keeps `Chain<LiveRel>` niche-less, and preserves special-case
  branches across `property_counts`, `constraint_keys`, `census`, and
  `memory/account` for a single schema shape that `CompactProps` already packs
  compactly. Rejected.
- **Keep `type_name: Arc<str>` on `LiveRel`.** Saves one lock-free array lookup
  in `TokenDict<RelTypeId>` on materialization at the cost of 16 B per
  relationship version in RAM. Rejected: `Interner::rel_type_name` and
  `rel_type_name_arc` are lock-free indexed reads.

## Consequences

- Every `{id, amount, ts}` relationship interns its keys on creation and restore
  and reads back identically to every other relationship property map across
  in-memory queries, WAL replay, checkpoint restore, and relationship indexes.
- MVCC relationship slots shrink from 128 B to 56 B on 64-bit targets (a 56%
  reduction in per-relationship slot footprint), and property-less relationships
  allocate zero heap bytes for properties.
- Relationship memory accounting uses the same packed-record charge as nodes,
  removing `PayloadForm`, `PayloadKeyIds`, `RelPayload`, `TRIPLE_KEYS`, and
  `prop_vec_heap`.
- Removing `id`, `amount`, or `ts` from a `{id, amount, ts}` relationship now
  includes that key's `PropKeyId` in the ADR-0687 changed-token report.
