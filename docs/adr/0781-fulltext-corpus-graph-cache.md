---
type: adr
area: engine
claim: cb88f2a4369da78d434d8f1e0bb52fa11a2de0c1
date: 2026-12-04
deciders: Relate maintainers
name: 0781-fulltext-corpus-graph-cache
status: accepted
tags:
  - executor
  - index
  - perf
  - search
title: Cache fulltext corpora across statements on the graph with selective write-dirt invalidation
REFERENCES:
  - "[[adr/0018-concurrent-snapshot-reads]]"
  - "[[adr/0042-graph-memory-limit]]"
  - "[[adr/0063-lazy-string-index-postings]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0654-profile-expression-memo-counters-and-bytes]]"
  - "[[adr/0657-executor-memo-budget-open-setting]]"
  - "[[adr/0705-vector-search-packed-matrix]]"
  - "[[adr/0778-fulltext-inverted-corpus-posting-scans]]"
---

# 0781: Cache fulltext corpora across statements on the graph with selective write-dirt invalidation

## Context

[ADR-0778](./0778-fulltext-inverted-corpus-posting-scans.md) replaced the
fulltext forward walk with per-field inverted posting lists, making each scan
`O(1)` for absent terms and `O(df)` for selective terms. The corpus itself,
however, still lives in the per-statement `CorpusMemo`, so every new statement
re-enumerates and re-tokenizes the index population before running its first
posting lookup. On an unchanged store, repeat fulltext queries — whether
through `SEARCH` or `db.index.fulltext.query*` — remain `O(population)`
end-to-end.

## Decision

1. **Graph-level lazy corpus slots.** `Graph`'s index bundle holds one lazy
   cache slot per `(entity kind, covered labels/types, properties in
   definition order, index analyzer)`, the fulltext twin of the packed vector
   matrix ([ADR-0705](./0705-vector-search-packed-matrix.md)). Both node
   indexes (single- and multi-label) and relationship indexes share the same
   slot table. Each slot holds an immutable `Arc`-shared inverted `Corpus`
   built at a committed snapshot timestamp beside a timestamped dirty mark.
   Slots are created lazily on first query, removed when a matching fulltext
   index is dropped, and cleared on whole-index rebuilds (reopen, restore,
   aborted write).
2. **Served only when exact; per-statement fallback preserved.** A read takes
   the graph slot when it has no uncommitted scratch writes and its snapshot
   is at or after the slot's built timestamp with no unapplied dirty write
   visible to that snapshot ([ADR-0018](./0018-concurrent-snapshot-reads.md)).
   A cold slot declines while a write window is active or the store head is
   past the reader's snapshot so a first build behind head can never publish
   rows missing an untracked write. A warm slot never rewinds for an older
   pinned snapshot. Any reader the graph slot declines — uncommitted overlay
   writes, older pinned snapshots, or in-flight cold builds — falls back to
   the existing per-statement `CorpusMemo`, which stays bounded by its slot
   cap and per-statement meters
   ([ADR-0463](./0463-expression-allocation-budget.md),
   [ADR-0654](./0654-profile-expression-memo-counters-and-bytes.md),
   [ADR-0657](./0657-executor-memo-budget-open-setting.md)).
3. **Selective write-dirt invalidation.** Entity and label mutation seams
   stamp only the cached slots a write can actually change, strictly after
   installing the new version (apply-before-dirty):
   - Node creates, deletes, and actually-added or actually-removed labels
     dirty node slots covering any touched label.
   - Node property sets and removals dirty node slots covering both a label
     on the node and the written property.
   - Relationship creates and deletes dirty relationship slots covering the
     relationship's type; relationship property sets and removals dirty
     relationship slots covering both the type and the written property.
   - Writes to other labels, other relationship types, other properties, or
     no-op removals leave cached slots clean. Dirty stamps carry the write's
     timestamp so concurrent readers at an older clean snapshot keep using
     the cached corpus while readers at or after the write rebuild lazily.
4. **Graph-level memory accounting.** A graph-level corpus cache outlives any
   individual statement, so the per-statement expression and memo meters
   ([ADR-0463](./0463-expression-allocation-budget.md),
   [ADR-0654](./0654-profile-expression-memo-counters-and-bytes.md),
   [ADR-0657](./0657-executor-memo-budget-open-setting.md)) do not govern
   it and are not charged when a query hits a graph slot. Its memory is held
   as a derived index cache outside the logical graph charge
   ([ADR-0042](./0042-graph-memory-limit.md)), beside the lazy postings
   ([ADR-0063](./0063-lazy-string-index-postings.md)), key statistics, and
   packed vector matrices ([ADR-0705](./0705-vector-search-packed-matrix.md)).
   Folding derived graph caches into a unified graph-level budget remains a
   separate decision for all of them.
5. **No planner or scoring changes.** Ranking, analyzers, query parsing,
   `SEARCH` and procedure surfaces, and PROFILE plan shapes are unchanged.
   Off-by-default `test-hooks` counters expose graph-slot builds and serves
   so differential and work-pin tests verify caching and invalidation without
   wall-clock dependence.

## Alternatives considered

- **Incremental per-document posting updates on write.** Keeps the cache warm
  across small writes, at the cost of mutating posting lists and BM25 lengths
  in place under reader synchronization. Deferred: invalidation with lazy
  rebuild keeps `Corpus` immutable (`Arc`-shared lock-free during scans) and
  already eliminates rebuilds on reads and unrelated writes.
- **Charge graph-cached corpora to the building statement's memo budget.**
  Arbitrarily penalizes whichever query happens to warm a shared cache and
  breaks the per-statement meter's lifecycle semantics. Rejected.

## Consequences

- Second and subsequent fulltext queries over an unchanged store — or after
  writes outside an index's labels/types and properties — pay only the
  posting-list scan (`O(1)` for absent terms, `O(df)` for selective terms),
  flat across index sizes.
- Queries on committed snapshots no longer allocate or charge per-statement
  `CorpusMemo` bytes; only fallback paths (uncommitted scratch writes,
  declined older snapshots) use the statement memo.
- Dropping a fulltext index or rebuilding indexes releases its cached corpus.

## Later references

[ADR-0954](./0954-fulltext-corpus-edit-journal.md) adds an edit journal beside
the dirty span. Section 2's rule that a slot with a write pending at the
reader's snapshot is never served stands for every hit; an exact-term miss
the journal proves is answered empty without a rebuild and leaves the slot
dirty.
