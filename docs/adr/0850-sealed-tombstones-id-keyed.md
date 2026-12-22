---
type: adr
area: engine
claim: 30e123e824b01a5b8287ce73be868d354753ea79
date: 2026-12-09
deciders: Relate maintainers
name: 0850-sealed-tombstones-id-keyed
status: accepted
tags:
  - perf
  - storage
title: Stable relationship deletion cost — id-keyed sealed tombstones and commit-time reclaim of unpinned deletes
REFERENCES:
  - "[[adr/0355-fxhash-core-maps-and-interned-domain-reads]]"
  - "[[adr/0551-sealed-delta-adjacency-store]]"
  - "[[adr/0599-adjacency-floor-arena]]"
---

# ADR-0850: Stable relationship deletion cost — id-keyed sealed tombstones and commit-time reclaim of unpinned deletes

## Context

ADR-0551's sealed-adjacency side table records a versioned tombstone per
superseded hop; ADR-0599's arena stores them as one `Vec<Tombstone>` per
(node, type) entry. Every delete of a relationship at a node appends one
tombstone to the entry's list, and three paths scan that list linearly:

- `ArenaStore::tombstone_deleted` dedupes a re-tombstoned id (a delete
  after a reposition) with `list.iter().find(|t| t.id == id)`;
- `Graph::price_sealed_event` (the memory accounting the delete path
  charges before the tombstone lands) asks `fresh_tombstone_count`, which
  hashes every existing tombstone id against the incoming id set — a
  SipHash per tombstone per delete;
- `visible_hops` filters a sealed chunk's decoded hops with a
  `tombstones.iter().find(...)` per hop — O(hops × tombstones) per read
  of a delete-heavy sealed chunk.

Tombstones are reclaimed only by the checkpoint fold, so between
checkpoints — forever, on an in-memory store — the list grows with every
delete. A "move a pointer relationship" loop (MATCH, DELETE, CREATE the
one relationship of one node) is therefore quadratic: measured on the
AoC finding's own repro, four consecutive 2,000-cycle runs cost
0.07 s → 0.14 s → 0.32 s → 0.49 s, with a sampling profile attributing
~99% of `delete_rel` to `price_sealed_event`'s per-tombstone hashing.

The delete path has a second accumulator with the same shape: ADR-0551
keeps a deleted hop's slot in the delta chunk (a versioned tombstone
keeps it visible to older snapshots), and only the checkpoint fold's GC
`gc_rel_chain` prunes it. Between checkpoints the chunk
grows with every delete, and every later MATCH on the node scans the
whole history — a sampling profile of the same loop after the tombstone
fix attributes ~85% of the remaining time to `copy_hop_ids`' merge over
the growing chunk.

## Decision

The entry's tombstone container becomes an id-keyed map —
`IdMap<RelId, Tombstone>` (the crate's sanctioned engine-id map,
Fx-hashed, ADR-0355) — with the relationship id as the key instead of a
vector element:

- `tombstone_deleted` dedupes through the map's entry API: O(1), same
  semantics (a delete stamps `deleted` on a reposition's tombstone; a
  reposition never overwrites a delete's stamp).
- `fresh_tombstone_count` is one map lookup per incoming id.
- `visible_hops` filters hops with one map lookup per hop.
- The fold's consumption (`live_tombstones`, `put_chunk`) is
  order-independent — it filters each tombstone against the sealed and
  delta id sets — so the map's unordered iteration changes no outcome;
  the fold boundary keeps its `Vec<Tombstone>` spelling, collected from
  the map.

Memory accounting stays exact and changes formula, not policy: the
per-entry tombstone vector's `vec_heap(len, tombstone_stride())` terms
(`tombstone_growth_bytes`, `fresh_sealed_chunk_floor_bytes`,
`entry_column_growth`, the arena floor) are replaced by the map's
charged capacity — one new `memory::` helper beside the existing
`hashset_i64_bytes`, pricing hashbrown's slot array at the map's
`capacity()`. The entry column's per-entry header grows with it (the
map's 48-byte header replaces the vector's 24), so a sealed entry costs
24 bytes more whether or not it has ever tombstoned; a tombstone-free
entry's map allocates nothing on the heap.

**Commit-time reclaim of unpinned deletes.** The checkpoint GC's
horizon rule gains a commit-time spelling: the apply pass stashes the
commit's `DeleteRel` ids, and after the write window's end publishes the
commit timestamp, each rel whose tombstone is at or below the pins'
horizon has its two adjacency hops pruned outright. The version chain
itself stays for the checkpoint GC — only the hop, the structure every
scan walks, is pruned — and a delete a pinned reader can still see is
left untouched, exactly as the checkpoint GC leaves it. The pass is
bounded by the commit's own delete count, so a commit without deletes
pays one emptiness check. WAL replay takes the same pass, so a replayed
adjacency stays identical to the live writer's.

A pruned hop's emptied delta chunk drops (a re-created type re-appends
at first-seen order's end); its zero-hop sealed region — the tombstone
the delete recorded — stays, so the admission estimate's sealed terms
stand as priced, and the fold gains a region-only visit arm to reclaim
those tombstones: a node with no delta entry holds no delta hops, so a
streamless entry's tombstones are all dead at the horizon.

The charge is the delta floor's before/after, the delete path's own
accounting spelling, so `used_bytes` never drifts from the recount
oracle. The admission estimate predicts the refund for the deletes it
can prove reclaimable (no reader pinned) and delta-resident, refunding
the hop and emptied-chunk terms beside the existing tombstone terms. A
pin acquired between the estimate and the commit keeps the hop: the
apply then lands more than estimated, never less — bounded by the
racing commit's delete count.

## Consequences

- Deletion cost at a node is decoupled from the number of earlier
  deletes there: the AoC relink repro's four runs flatten to the first
  run's cost — 0.07/0.14/0.32/0.49 s becomes 0.04/0.03/0.03/0.03 s —
  kept as a regression test with a 2× first-run bound.
- `Supersede::Repositioned` and `Supersede::Deleted` share the one
  container, as before; the reclaim horizons and the fold's resolution
  rules are untouched.
- The commit path gains work proportional to its own delete count (one
  horizon read plus one hop removal per deleted relationship); the
  checkpoint GC keeps its whole-graph walk as the backstop for deletes
  that were pinned at their commit, and the fold's region-only arm
  reclaims the tombstones their regions keep.
- A relationship type whose hops all die at an unpinned commit loses its
  chunk slot: a later create of the type appends at first-seen order's
  end. Chunk order is not part of the store's contract (the adjacency
  reference-model suite compares it normalised where order is
  uncontracted); the reference model mirrors the new rule.
- Charged bytes for tombstone-heavy entries rise slightly (map capacity
  vs packed vector); the memory-shape envelopes' bands absorb the shift,
  and the charge remains exact against the live structure.
