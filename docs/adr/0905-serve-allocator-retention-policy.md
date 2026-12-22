---
type: adr
area: engine
date: 2026-12-11
deciders: Relate maintainers
name: 0905-serve-allocator-retention-policy
status: accepted
claim: 3628955776da8e57f0306314d6bbe1d9fdb4ef8f
tags:
  - memory
  - allocator
  - serve
title: A served store returns transient query memory to the OS under concurrent load
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0664-load-threads-and-open-peak-memory]]"
---

# 0905: A served store returns transient query memory to the OS

## Context

A served store under concurrent clients keeps resident memory it no longer
uses. On a synthetic 600k-node graph served over HTTP in a 2 GB Linux
container (glibc malloc, release binary), eight concurrent clients running a
mixed read workload took resident memory from 734 MB at idle to 1360 MB, and
it was still 1360 MB 180 seconds after the load stopped. One client running the
same mix stayed flat (735 to 775 MB).

The retained memory is allocator behaviour, not engine state:

| Configuration (8 clients, 150 s) | Peak RSS | RSS 30 s after load |
| --- | --- | --- |
| glibc default | 1360 MB | 1360 MB |
| `MALLOC_ARENA_MAX=2` | 1361 MB | 1361 MB |
| `MALLOC_ARENA_MAX=1` | 1317 MB | 1317 MB |
| `MALLOC_MMAP_THRESHOLD_=131072` | 811 MB | 668 MB |
| musl-static (the container image's allocator), default | 828 MB | 570 MB |
| mimalloc as the binary's global allocator, glibc build | 929 MB | 605 MB |
| mimalloc as the binary's global allocator, musl build | 882 MB | 674 MB |

The musl run completed 284 statements in the 150 s window against 1210 for
glibc default and 1114 for glibc with the pinned threshold: musl's allocator
returns memory but serialises concurrent allocation, a throughput cost of about
4x on this mix. With mimalloc the musl build completed 1106 statements and the
glibc build 1122, so mimalloc removes both the glibc retention and the musl
slowdown; its cost is the dependency and a slightly higher peak.

glibc raises its mmap threshold dynamically, up to 32 MB, after the first large
frees. From then on the large transient buffers a query builds (result
batches, sort and expansion buffers) come from the heap instead of `mmap`, and
`free` leaves them resident: only the top of the heap is trimmed. Capping the
arena count does not change this, so per-thread arena fragmentation is not the
cause. Pinning the threshold makes large buffers `mmap` allocations that return
to the OS on free.

Relate's release binaries do not bundle an allocator, so every embedding and
every container takes the platform's default. The shipped container image is
musl-static: it does not retain (table above) but pays in throughput, so the
retention finding is a glibc-asset finding and the musl finding is speed.

## Options

1. **Pin the mmap threshold at serve startup on glibc** (`mallopt(M_MMAP_THRESHOLD, 128 KiB)`
   before the first allocation). One call, no dependency. Measured above. Cost:
   large allocations pay an `mmap`/`munmap` and page faults per query instead
   of reuse; needs the query-latency A/B before it is accepted. glibc-only,
   and setting it disables the dynamic threshold.
2. **mimalloc as the global allocator of the `relate` binary.** Uniform across
   platforms and musl; a purge delay returns memory. Adds a native dependency
   to the product binary (R6 applies to engine crates only, the binary is a
   surface), changes every allocation's performance profile, and needs the
   full A/B and loadtest gates. Measured above: it fixes both cases.
3. **A periodic `malloc_trim(0)` while no statement runs.** Returns freed pages
   from the heap, not only its top. glibc-only, does not lower the peak, and
   needs an idle signal the server does not have today.
4. **Cap the arena count.** Ruled out: no measurable effect.

## Decision

The two allocators need different answers. The glibc assets retain, and
option 1 (the threshold pin) fixes that with no dependency. The musl image does
not retain but is about 4x slower under concurrency; that throughput finding
is tracked on its own and is not decided here. Mimalloc (option 2) is the
candidate both share, and stays open for whichever of the two decisions needs
it.

## Consequences

- A served store's resident memory follows its live state again, so a copy that
  fits idle in a small sandbox keeps fitting under load.
- A change to the process allocator policy is observable in `SHOW SETTINGS`
  (the resolved row names the policy) and documented in `docs/api/cli/spec.md`.
- The pin's query-latency A/B is recorded above (within the bar); the
  memory-shape test is the release-test pin that merged with it.
- The decision does not change ADR-0463 charging: charged bytes are unchanged,
  only what the allocator keeps after a free.

## Measured cost of the pin

The pin trades heap reuse of large buffers for an `mmap`/`munmap` per large
allocation, so it was measured against the default dynamic threshold on the
same binary, only `MALLOC_MMAP_THRESHOLD_` differing (glibc, Linux container,
2 CPUs, 6 GB):

- **Query-latency suite, SF0.1, all 30 queries, four interleaved A/B runs
  (A default, B pinned at 128 KiB):** geomean engine p50 B/A 0.991, wall p50
  0.993; peak RSS 786-791 MiB pinned against 809-814 MiB default. The slowest
  ten queries by p50: q19 0.97, q11 0.97, q20 1.04, q5 0.99, q8 1.01, q17 0.91,
  q30 0.78, q13 1.01, q12 1.01, q27 1.05. Two queries exceed +5% (q24 and q28,
  both 1.056), both about 30 microseconds with 16 percent run-to-run spread
  (about 1.6 microseconds absolute); B is slower in 62 of 120 query pairs, a
  coin flip. No query class loses more than the +5% bar beyond noise.
- **8-client served throughput, 600k-node graph, 120 s, three runs each:**
  statements completed at the 100 s mark 828, 997, 814 default and 840, 935,
  944 pinned (means 880 and 906); peak RSS 1218-1388 MB default against about
  808 MB pinned. The single-run 1210 against 1114 recorded above was noise.

The latency suite runs in-process and never calls `serve`'s startup, so its B
side sets the same value through glibc's own environment variable.

## Reproduction

A 600k-node `:P` graph with a 600k-relationship ring, `relate serve --http`,
eight client threads for 150 s over the HTTP Query API with five read
statements (property lookup, 50k-row expand, grouped aggregate, 20k-row
ORDER BY, two-hop count), RSS read from `/proc/1/status` in a 2 GB / 4 CPU
container. Idle residency of about 735 MB for this graph is engine state and
is a separate follow-up, not part of this decision.
