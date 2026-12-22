---
type: adr
area: engine
claim: 35a7cf468d2f6c0b8a1fb38be8410692212ba661
date: 2026-12-09
deciders: Relate maintainers
name: 0842-vector-scan-f32-accumulation
status: accepted
tags:
  - executor
  - perf
  - search
  - vector
title: The vector scan accumulates in f32 and keeps the exact rerank
REFERENCES:
  - "[[adr/0256-vector-search-flat-scan-rewrite]]"
  - "[[adr/0705-vector-search-packed-matrix]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0736-vector-stored-precision]]"
  - "[[adr/0772-float16-default-stored-precision]]"
  - "[[adr/0801-vector-companion-overfetch-default]]"
  - "[[adr/0822-embedding-producer-default-precision]]"
  - "[[adr/0855-vector-query-float32-range-rejection]]"
---

# 0842: The vector scan accumulates in f32 and keeps the exact rerank

## Context

[ADR-0256](./0256-vector-search-flat-scan-rewrite.md) fixed the score
contract: the scan accumulates the dot product and the candidate norm (and
the squared distance) in `f64` and rounds the finished score to `f32`, so
the packed kernels are bit-identical to the `Value`-coordinate walk.
[ADR-0706](./0706-vector-packed-coordinates.md) added the packed
coordinate buffer and [ADR-0772](./0772-float16-default-stored-precision.md)
made FLOAT16 the stored kind of a vector that declares none, so the
half-width buffer is the default shape a scan reads.

Both FLOAT32 and FLOAT16 rows were then scored with `f64` accumulation.
The FLOAT16 buffer's halved bytes therefore bought memory, not scan time:
the kernel is arithmetic-bound, and the `f16 → f32` widen is pure overhead
on top of the same `f64` multiply-adds. Measured on an Apple M4 Max, one
process, release build, 100,000 × 1024 coordinates, exact scan
(`vector.quantization.type: NONE`): FLOAT32 47.2 ms vs FLOAT16 51.2 ms for
cosine (1.08x), 40.5 vs 45.5 ms for euclidean (1.12x). The scan is the
statement's dominant cost; the surrounding population enumeration and
per-row property read are ~6 ms (13–15%), and are family-independent.

The scan score is consumed two ways. The bulk sweep scores every candidate
to pick a top-k window. The companion's exact rerank
([ADR-0801](./0801-vector-companion-overfetch-default.md)) rescores a
bounded overfetch window (`expansion × limit`, tens to low thousands of
rows) and its scores are the ones the statement returns. Both currently
run the same `f64` kernel.

## Decision

**The bulk scan accumulates in `f32`; the exact rerank keeps `f64`.**

### Scan accumulation

- The query is narrowed to `f32` once per search (`PreparedQuery`), and its
  norm is computed in `f64` from that `f32` representation.
- Products are accumulated in `f32` in sixteen independent accumulators
  over a chunk of at most 64 coordinates; each chunk's `f32` partial sums
  are added into an `f64` total; the final reduction is in `f64`. The
  scheme is the same for the dot product and the candidate norm, and for
  the squared euclidean distance.
- This applies to the packed FLOAT32 and FLOAT16 rows on x86-64 and
  aarch64. BFLOAT16 keeps the `f64` packed kernel (its decode is a shift
  and already at parity); the `Value`-list, the wide `f64`/integer
  families, and targets without the block kernels (wasm32) keep the `f64`
  path.
- The finished raw score still goes through the unchanged
  score rounding chain of [ADR-0256](./0256-vector-search-flat-scan-rewrite.md)
  (`cosine_score`, `euclidean_score`): the user-visible score is rounded to
  `f32` exactly as before. Only the pre-rounding accumulation changed.

### Query precision and the aarch64 variant

- The general scan uses an **`f32` query** on every target. It is
  deterministic: the accumulation order is fixed by the source (no
  reassociation), so the same store and query score identically on every
  host.
- The narrowing is the canonical coordinate coercion (not a raw cast): a
  query with a non-finite or out-of-range (above `f32::MAX`) coordinate, or
  one whose nonzero coordinates all underflow to zero in `f32`, cannot be
  represented and **declines to the exact `f64` kernel** instead of scoring
  `NaN`. The same rule declines the `f16` query form when narrowing fails.
- On **aarch64 with `FEAT_FHM`**, the FLOAT16-stored **cosine** path may
  additionally narrow the query to `f16` and use `FMLAL`/`FMLAL2`
  (`f16 × f16 → f32` widening multiply-accumulate; eight coordinates per
  instruction pair). This is selected at runtime
  (`is_aarch64_feature_detected!("fhm")`), never by a raised target CPU,
  and only for the FLOAT16 family and the cosine metric.
  - **Explicit rule:** this path's scores are *not* bit-identical across
    hosts. It is the one place a scan score may differ by host. The
    measured bound is given below; a tie between candidates whose scores
    differ by less than that bound may order differently on an aarch64
    host than on another.
  - **Euclidean never uses the FMLAL algebraic identity**
    (`d² = ‖q‖² − 2q·r + ‖r‖²`): for near-duplicate rows the subtraction
    cancels and the measured relative `d²` error reached 11.8% for a
    planted self-row, which would corrupt exact-scan ranking. Euclidean
    keeps the `f32`-accumulated squared difference.

### Error bound

Measured against the `f64` kernel over a 100-query, 100-cluster corpus of
1024-dimensional rows (20,000 rows), plus a uniformly random corpus:

| path | max absolute score error | top-10 rank agreement | notes |
| --- | --- | --- | --- |
| `f32` query + `f32` accumulation, cosine | 5.96e-8 | 1000/1000 | error is the existing `f32` score rounding |
| `f32` query + `f32` accumulation, euclid | 5.96e-8 | 1000/1000 | planted-row `d²` relative error 6.3e-6 |
| `f16` query, FMLAL, cosine (aarch64+FHM) | 1.38e-5 | 994/1000 | `f16` query rounding |

The written contract is the conservative envelope of those measurements:
for coordinates bounded by the FLOAT16 range and dimensions up to 4096,
the `f32`-accumulation path's absolute score error is **≤ 1e-5**, and the
FMLAL cosine path's is **≤ 1e-4**; the `f32`-accumulation path's relative
`d²` error on a row whose `d²` is small is **≤ 1e-4**. The tests assert
these bounds on a corpus that distinguishes the paths from an `f16`
accumulator (which would exceed them).

### What stays exact

- **The companion's exact rerank keeps the `f64` kernel** and its
  bit-identical-to-the-`Value`-walk scores. The differential suites that
  compare a companion answer with the non-companion sweep therefore compare
  the same id set and each id's score within the bound above — not bit for
  bit, and not the order (a pair of candidates whose scores differ by less
  than the bound may swap). The two kernels intentionally differ only by
  that bound. The companion path
  ([ADR-0801](./0801-vector-companion-overfetch-default.md)) returns the
  rerank's scores, so its user-visible scores are exact; only the
  approximate stage that selects the overfetch window is unchanged and
  approximate as before.
- The plain exact scan (`vector.quantization.type: NONE`, no companion)
  returns the `f32`-accumulated, `f32`-rounded scores under the bound
  above.
- `vector.similarity.cosine`/`.euclidean` and the `Value`-list path are
  untouched.

## Consequences

- FLOAT16 becomes faster than FLOAT32 on the exact scan instead of slower:
  measured 100k × 1024, release, load-stamped, FLOAT16/FLOAT32 cosine
  51.2/47.2 = 1.08x before → **42.8/45.4 = 0.94x** with `f32`
  accumulation, and **27.1/45.4 = 0.59x** on aarch64+FHM; euclidean
  45.5/40.5 = 1.12x → **34.9/34.9 = 1.00x**. FLOAT32 also improves by
  14–18% on euclidean.
- The half-width buffer now buys scan time as well as memory, which is the
  point of the FLOAT16 default ([ADR-0772](./0772-float16-default-stored-precision.md),
  [ADR-0822](./0822-embedding-producer-default-precision.md)).
- The score is no longer bit-identical to the `Value` walk on the bulk
  scan. This supersedes the "bit-identical by construction" clause of
  [ADR-0256](./0256-vector-search-flat-scan-rewrite.md) and
  [ADR-0705](./0705-vector-search-packed-matrix.md) for the bulk scan
  only; the rerank keeps it.
- Host-dependent ordering is confined to the aarch64+FHM FLOAT16 cosine
  path and bounded as stated. A deployment that needs identical ordering
  across hosts should not rely on scores closer than the bound.

## Later references

- [ADR-0256](./0256-vector-search-flat-scan-rewrite.md): its
  bit-identical scan-score contract now applies to the exact rerank and
  the reader path; the bulk scan uses the bounded `f32` accumulation
  defined here.
- [ADR-0705](./0705-vector-search-packed-matrix.md): its
  `f64`-accumulated, `f32`-rounded score clause is narrowed the same way.
- [ADR-0855](./0855-vector-query-float32-range-rejection.md): a query
  coordinate above the FLOAT32 range no longer declines to the exact
  kernel; the search rejects it with `ArgumentError` before the scan. The
  underflow and `f16` decline arms stand.
