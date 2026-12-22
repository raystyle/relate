---
type: adr
area: engine
claim: 7529000857bf96d53bdf02d8f8071d0b6b558ea6
date: 2026-12-11
deciders: Relate maintainers
name: 0898-tiered-ordered-label-membership
status: accepted
tags:
  - executor
  - indexing
  - memory
  - performance
title: Tiered ordered label membership for streaming labeled id scans
REFERENCES:
  - "[[adr/0171-lazy-per-label-snapshot-probe]]"
  - "[[adr/0589-label-set-counts-for-grouped-label-aggregates]]"
  - "[[adr/0595-label-index-reclamation-at-apply]]"
  - "[[adr/0611-index-backed-aggregates]]"
  - "[[adr/0853-index-ordered-scan-stops-an-order-by-limit-window]]"
---

# 0898: Tiered ordered label membership for streaming labeled id scans

## Context

`Graph::indexes.label_index` previously stored each interned label's candidate
node set as a `HashSet<NodeId>`. Because a hash set has no ordering, every
labeled scan — including windowed queries such as
`MATCH (n:L) RETURN n ORDER BY id(n) [DESC] SKIP s LIMIT k` and range queries
such as `MATCH (n:L) WHERE id(n) > $a RETURN id(n)` — copied the entire label
bucket, checked snapshot visibility across every member, and sorted the full
result (`O(k log k)`) before the window or range filter could stop.

Replacing `HashSet<NodeId>` with a pure dense bitmap (`PresenceBits`, 1 bit per
node slot) would make dense labels ~60x smaller and strictly ordered, but would
regress memory sharply on label-heavy graphs with many sparse labels (e.g.
1,000 labels of 20 nodes each over a 300k-node graph would consume ~37.5 MiB as
dense bitmaps vs ~0.32 MiB as hash sets).

## Decision

Replace each per-label `HashSet<NodeId>` in `Indexes::label_index` with a
tiered, strictly ordered `LabelSet`:

1. **Sparse tier (`Sparse(BTreeSet<NodeId>)`):** strictly ordered ascending and
   descending, `O(log k)` insert/remove/range-seek, and ~12 bytes per entry
   (matching or improving on `HashSet<NodeId>`'s ~16-18 bytes per entry).
2. **Dense tier (`Dense { bits: PresenceBits, dense_count: usize, overflow: BTreeSet<NodeId> }`):**
   one bit per dense node slot `0..len_bits` (`span / 8` bytes) plus an ordered
   `overflow` set for negative or sparse outlier ids, with cached `dense_count`
   for `O(1)` length.
3. **Promotion rule (Sparse to Dense):** on insert into `Sparse`, check once at
   power-of-two sizes `len >= 128` whether the dense bitmap over `0..=max_id`
   (capped at `MAX_DENSE_SLOT = 1 << 28`) uses no more memory than the sparse
   representation (`dense_bytes <= len * 12`, roughly >= 1% density). When
   inserting an outlier id into `Dense` whose growth would exceed `2x` the
   sparse budget, route that id into `overflow` instead of blowing up the
   bitmap.
4. **Chunked ordered streaming and lock order:** stream label ids in bounded
   chunks (64 ids) in ascending or descending `NodeId` order with optional
   `IdBounds` narrowing. Each chunk acquires one short `label_index` read
   guard, drops it, and filters the chunk under one short `nodes` read guard,
   preserving `Graph::index_add`'s `nodes -> label_index` lock order
   ([ADR-0171](./0171-lazy-per-label-snapshot-probe.md)).
5. **Exactness-window `SKIP` jump:** when the snapshot sees exact base stats
   ([ADR-0589](./0589-label-set-counts-for-grouped-label-aggregates.md),
   [ADR-0611](./0611-index-backed-aggregates.md)) and the label bucket's
   upper-bound entry count equals its exact live count from `CountProbe::Label`
   (no unreclaimed tombstones or relabels pending under
   [ADR-0595](./0595-label-index-reclamation-at-apply.md)), every entry in the
   bucket is live at the snapshot. The walker claims leading `SKIP` slots and
   advances to the `skip`-th member directly via hardware word `count_ones` on
   `Dense` (or `nth` on `Sparse`) with zero `nodes` reads. Any unreclaimed
   stale posting, active transaction scratch write, or older pinned snapshot
   declines the jump and streams through snapshot visibility checks instead.
6. **Executor integration:** extend `NodeIdWalk`
   ([ADR-0853](./0853-index-ordered-scan-stops-an-order-by-limit-window.md))
   and `CandidateStream` to drive single-label and multi-label conjunction
   `(n:A:B)` scans (using the smallest label as the ordered driver; `SKIP` jump
   restricted to unfiltered single-label `(n:L)`), while label expressions
   `(n:A|B)` continue to decline cleanly.

## Memory Analysis

| Graph profile | `HashSet<NodeId>` | Pure `PresenceBits` | Tiered `LabelSet` |
| --- | --- | --- | --- |
| 3 equal labels, 300k nodes (100k each) | ~6.9 MiB | ~112.5 KiB | ~112.5 KiB (~61x smaller) |
| LDBC SF0.1 (327k nodes, 8 labels) | ~7.5 MiB | ~320 KiB | < 250 KiB (~30x smaller) |
| Label-heavy sparse (1,000 labels x 20 nodes, 300k total) | ~320 KiB | ~37.5 MiB | ~240 KiB (~156x smaller than pure bitmap) |

## Consequences

- Labeled `ORDER BY id(n) [ASC|DESC] [SKIP s] LIMIT k` and `WHERE id(n) > $a`
  stop after the window with `PROFILE` db hits independent of the label's size.
- Full-label scans (`node_ids_with_label_at`) no longer sort their output.
- Memory is strictly lower than `HashSet<NodeId>` across both dense and
  label-heavy sparse graphs, and is reported accurately in `Graph::census`.
