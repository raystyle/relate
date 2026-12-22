---
type: adr
area: engine
claim: be4ad03e15dda0a8752b6d535a88eca14bc8252e
date: 2026-12-08
deciders: Relate maintainers
name: 0832-parallel-fulltext-corpus-build
status: accepted
tags:
  - executor
  - index
  - perf
  - search
title: Build the fulltext corpus in parallel chunks with batched property reads
REFERENCES:
  - "[[adr/0018-concurrent-snapshot-reads]]"
  - "[[adr/0111-engine-bounded-execution]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0735-vector-compact-durable-encoding]]"
  - "[[adr/0778-fulltext-inverted-corpus-posting-scans]]"
  - "[[adr/0781-fulltext-corpus-graph-cache]]"
  - "[[adr/0791-parallel-morsel-driven-execution]]"
---

# 0832: Build the fulltext corpus in parallel chunks with batched property reads

## Context

[ADR-0778](./0778-fulltext-inverted-corpus-posting-scans.md) inverted the
fulltext corpus and
[ADR-0781](./0781-fulltext-corpus-graph-cache.md) cached it across
statements, so a warm store answers an absent term in microseconds. The
remaining cost is the cold build: the first fulltext query after open
re-enumerates and re-tokenizes the whole index population, measured at
about 0.4 µs per indexed node in a release build (122 ms on a 300k-node
store, the entire `execute_ms` of the statement). The vector companion
faced the same cold-build shape and declined persistence
([ADR-0735](./0735-vector-compact-durable-encoding.md)): a derived cache
is rebuilt on open, and the build is kept fast instead — one chunked pass
on scoped worker threads
([ADR-0424](./0424-vector-binary-companion.md)). The fulltext build is the
same shape — one pass, per-document work independent — but ran
single-threaded, and its node arm read each indexed property by single
key ([ADR-0706](./0706-vector-packed-coordinates.md) decision 3), paying
one store read-guard acquisition and one interner lookup per document.

Phase measurement at 300k documents: enumeration 9 ms, per-document
read+tokenize 63 ms, posting assembly 35 ms. A first parallel attempt
scaled to only 1.8× on an 8-core machine: the per-document read guard,
not tokenization, serialized the workers on the store lock's reader
count.

## Decision

1. **Chunked parallel build on the canonical worker pool.** Populations
   at or above 8192 documents build in fixed 4096-document chunks through
   `run_chunks_parallel` (the shared scoped worker-pool driver, [ADR-0791](./0791-parallel-morsel-driven-execution.md)'s
   budget, worker-count, nested-guard, headroom, cancellation and
   panic-propagation policies) — the vector companion's build pattern
   ([ADR-0424](./0424-vector-binary-companion.md)) on the pool every
   parallel operator already uses. Each worker materializes its own
   `ExecGraph` from the statement's `SharedReadView`, builds chunk-local
   per-field tables (statistics, length column, postings) with *global*
   document indices, and the merger places chunks by index and
   concatenates in document order — `TermPostings` gains an `append` that
   rebases `pos_end`. The corpus's content is independent of the thread
   count; chunk boundaries are fixed by document count, not by worker
   scheduling.
2. **Batched chunk reads for the node arm.** Each (chunk, field) reads
   its documents' values through the executor's canonical batch read
   (`ExecGraph::node_prop_batch`), keeping
   [ADR-0706](./0706-vector-packed-coordinates.md)'s single-key policy —
   no per-candidate full-map rebuild — while removing the per-document
   read-guard acquisition that serializes parallel workers on the store
   lock's reader count. The relationship arm keeps its sweep-record
   source; its values are already in hand.
3. **Decline rules unchanged in spirit.** The serial build stays the
   fallback whenever the pool declines — small populations, single-core
   machines, pending scratch writes (the per-statement `CorpusMemo` path
   of [ADR-0781](./0781-fulltext-corpus-graph-cache.md)), nested workers,
   tight memory headroom, wasm32 — and runs one chunk through the same
   per-chunk builder, so the tokenize-and-post body exists once.
   Cancellation rides the pool's per-chunk polls plus the builder's
   per-document sampled ticks ([ADR-0111](./0111-engine-bounded-execution.md));
   a cancelled statement abandons the build and publishes nothing.
4. **No persistence.** The corpus stays a derived in-memory cache,
   rebuilt on open — the vector companion's standing decision
   ([ADR-0735](./0735-vector-compact-durable-encoding.md)). A corpus that
   survives open would need a storage format, manifest ownership, and
   staleness semantics against
   [ADR-0781](./0781-fulltext-corpus-graph-cache.md)'s write-dirt
   invalidation; at the measured post-change cost (~45 ms at 300k
   documents, ~0.15 µs per node) that surface is not earned. This ADR
   adds no executor rung and no predicate compiler: the change is inside
   the corpus builder, and the scan path
   ([ADR-0778](./0778-fulltext-inverted-corpus-posting-scans.md)) is
   untouched.

## Alternatives considered

- **Persist the corpus with the checkpoint.** Closes the cold build
  entirely for previously-queried indexes, at the price of a versioned
  binary format, manifest references, object retirement, and
  WAL-replay staleness semantics. Rejected for now per
  [ADR-0735](./0735-vector-compact-durable-encoding.md)'s precedent: the
  parallel build brings the cold cost to the same order as the open's own
  WAL replay, and the steady state is already cached. Revisit if
  millisecond-scale first-query latency on multi-million-node stores
  becomes a requirement.
- **Incremental write-time maintenance of postings.** No cold build at
  all, but tokenization moves onto the write hot path, removals need a
  retained document-to-terms forward map (a second structure), and the
  write-dirt invalidation model of
  [ADR-0781](./0781-fulltext-corpus-graph-cache.md) is replaced.
  Disproportionate for a cold-start-only cost.
- **Parallelize without batching reads.** Measured at 1.8×: workers
  contend on the store lock's reader count. Rejected by measurement.

## Consequences

- The cold fulltext build drops ~3.2× at 300k documents (207 ms → 65 ms
  statement time in a fresh process; 122 ms → ~55 ms for the build
  itself), scaling with core count; small populations and the
  per-statement fallback are byte-identical to today.
- Corpus content — document order, postings, positions, BM25 statistics —
  is identical to the serial build, pinned by a serial-vs-parallel
  differential test; scores remain bit-exact.
- Cancellation now covers the cold build; a cancelled first query leaves
  the graph cache slot cold for the next reader.
- The build's retained-memory charging
  ([ADR-0781](./0781-fulltext-corpus-graph-cache.md),
  `Corpus::heap_bytes`) is unchanged in kind; merged chunk tables settle
  at the same content with possibly different spare capacity.
