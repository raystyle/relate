---
type: adr
area: engine
claim: 51ef0840692a8347043affd20595e8f6392c5bd9
name: 0424-vector-binary-companion
status: accepted
tags:
  - perf
  - search
  - values
title: Vector SEARCH is a two-stage scan — a cheap prune over the stored coordinates (f32 SIMD, then a 1-bit RaBitQ companion), then an exact rerank
REFERENCES:
  - "[[adr/0256-vector-search-flat-scan-rewrite]]"
  - "[[adr/0705-vector-search-packed-matrix]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0735-vector-compact-durable-encoding]]"
  - "[[adr/0736-vector-stored-precision]]"
---

# ADR-0424: Vector SEARCH is a two-stage scan — prune cheaply, rerank exactly

## Context

[ADR-0256](./0256-vector-search-flat-scan-rewrite.md) made the flat vector
scan exact; [ADR-0705](./0705-vector-search-packed-matrix.md) added a packed
`f32` matrix; [ADR-0706](./0706-vector-packed-coordinates.md) packed the stored
coordinates. This ADR first proposed a sign-bit companion inside the value,
assuming no scan-side structure would need upkeep; the matrix is one, so this
revision replaces it.

The target is p50 below 100 ms at 1,000,000 x 1024. On one CI machine, modes
alternating in one job: matrix on 4.96, 12.43 and 120.8 ms against matrix off
6.65, 14.86 and 149.4 ms (10,000 x 384, 10,000 x 1024, 100,000 x 1024), and at
1,000,000 x 1024 1011 ms (matrix) and 2298 ms (value scan), with a 6.9 s matrix
first search. The matrix is a second full copy (+4 B per coordinate, +405 MiB at
100,000 x 1024), rebuilt after writes, declined for uncommitted writes and a
multi-label index; with half-width stored precision
([ADR-0736](./0736-vector-stored-precision.md)) an `f32` copy outgrows the data.
Cost per coordinate is flat with size (about 1.0 ns matrix, 2.2 value scan): one
eight-lane `f64` loop reading each coordinate through a closure, built for the
baseline ISA. Bandwidth is the other wall: 4.1 GB of `f32` at the 4.68 GB/s
measured there is about 880 ms.

## Decision

1. **The scan is two stages.** Stage 1 prunes every candidate cheaply to a
   superset of the top-k; stage 2 rescores the survivors with today's exact
   `f64` kernel, so scores are the ADR-0256 scores bit for bit. A row's filters
   are read only when the stage-1 window would retain it, as today.
2. **Four ordered steps, each its own change with a same-machine A/B:**
   1. One slice kernel for both scan paths (family matched once per row;
      bit-identical): a refactor with no standalone gain on the baseline build
      (same machine, alternating rounds: p50 1.00x at 10,000 x 384 through
      100,000 x 1024). It ships with step 3, not alone.
   2. The binary companion (decision 3): the step that can reach the target.
   3. An `f32` SIMD prune for the exact path (`vector.quantization.type` absent
      or `NONE`): AVX2 and FMA on x86-64, NEON on aarch64, runtime selected,
      scalar fallback always compiled; a row survives within the `f32` rounding
      bound of the k-th best and survivors are rescored in `f64`. It reads a
      per-vector squared norm stored with the packed value as an `f32` (4 B,
      computed in the constructor, re-derived at decode, never persisted per
      [ADR-0735](./0735-vector-compact-durable-encoding.md); outside equality,
      hash and order; counted in the logical charge); no `f64` is stored per
      vector and the norm never produces a returned score. The bar: the same
      commit built for x86-64-v3 runs today's kernel at 0.73-0.74x of the
      baseline build (10,000 x 384: 4.39 to 3.24 ms); this step must beat that.
   4. A parallel scan (per-chunk top-k, one merge), only if the above leave the
      scan slow; it needs its own design note (one thread per query today).
3. **The companion is RaBitQ** (Gao and Long, SIGMOD 2024, arXiv 2405.12497).
   Per index: a centroid and a seeded rotation. Per vector: the sign bits of
   the rotated, centered, unit vector (`ceil(D/64)` words) and a few `f32`
   scalars (centroid distance, the correction factor, for cosine and dot the
   centered vector's product with the centroid and the raw norm, taken in the
   build pass): 128 B of bits plus about 16 B at 1024 dimensions, 3.5% of an
   `f32` row. The query is centered, rotated and quantized to 4 bits; its inner
   product with the code is four AND-and-popcount passes over the bits, divided
   by the correction factor. The paper proves it unbiased, with error of order
   `1/sqrt(D)` bounded at probability `1 - 2 exp(-c0 eps0^2)` (`eps0 = 1.9`);
   its rotation is a dense random orthogonal matrix, too large per index, so
   here it is seeded and structured (sign flips and Walsh-Hadamard blocks over
   `D` padded to a multiple of 64, two rounds), which its proof does not
   cover: measured here, the bound at `eps0 = 1.9` was exceeded by 1.5% of
   pairs at 384 dimensions (no bias), so the scan widens it 1.6x. The path is
   approximate: recall is measured (decision 5) and every returned score is
   exact. Survivors are the rerank width times `k` by estimate, then up to as
   many more with the highest upper bound.
4. **Derived, never serialized.** The companion is a function of the stored
   coordinates and a seed derived from the index identity, built at the first
   search after open from a strided sample's centroid, with the matrix's
   invalidation (dirty tracking by write timestamp, served only when exact for
   the reader's snapshot, declined for uncommitted writes, multi-label and
   relationship indexes). A write quantizes against the fixed centroid; it
   rebuilds when the mean correction factor of added rows falls 0.05 below the
   build mean, or the row count doubles (starting values). A vector the code
   cannot represent (zero norm, equal to the centroid) and a query of another
   dimension go to the exact kernel, never dropped.
5. **Engagement gate and the matrix.** The recall bar and the default rerank
   width come from real embeddings, not synthetic data (random vectors have no
   neighbor structure: recall@10 was 0.45-0.79 at factors 3-12 on 100,000 x
   384). Measured on Cohere v3 (1024 dimensions, 200 queries, baseline x86-64
   build): recall@10 at factors 3, 6, 12, 24 is 0.9995, 1.0, 1.0, 1.0 at
   100,000 and 0.995, 1.0, 1.0, 1.0 at 1,000,000 (recall@20 at 1,000,000: 0.981,
   0.996, 1.0, 1.0). The bar is recall@10 of at least 0.99 at the default factor
   of 6, which any default flip also needs; the stored 3.0 would pass without
   margin, so the companion's width is the larger of the stored factor and 6.
   After step 3, re-run matrix on against off: if its advantage is about 1.1x or
   less, delete it; if it survives, the companion still subsumes it.
6. **Dispatch and the first search.** The baseline x86-64 build has no hardware
   popcount (POPCNT arrives at x86-64-v2), so a plain `count_ones` compiles to
   bit arithmetic that cannot keep up: about 64 million AND-and-popcount words
   per query at 1,000,000 x 1024 is roughly 20 ms with hardware POPCNT and
   several times that without. The goal therefore depends on runtime dispatch
   (POPCNT on x86-64, a wider tier only where a measurement shows it pays; NEON
   on aarch64) with an always-compiled scalar oracle and no new dependency. The
   release build stays at the baseline (keeping pre-Haswell CPUs and the ISA
   gate's contract); the gate reads a note a `target_feature` function does not
   raise, checked on a stand-in build and owed to the release lane. The build
   must cost no more than the matrix's first search at 1,000,000.
7. **Names.** A BINARY-quantized index (`vector.quantization.type`; `SCALAR`
   stays admission-only) is served by the companion while the diagnostic engine
   switch `RELATE_VECTOR_COMPANION=on` is set: every index stores BINARY by the
   Neo4j-compatible DDL default, so the option alone cannot be the opt-in, and
   the switch keeps all indexes exact until decision 5 passes; whether to flip
   the default or add an index option is then decided. The rerank width is
   `vector.default_search_expansion_factor`, floored at 6. No Cypher syntax is
   added. PROFILE's vector-scan group gains a third count, `VectorScanCompanion`
   on the wire and `companion` in the plan JSON.

## Rung rule

A prune then an exact rerank is not expressible with `Scan`, `Filter` and
`Aggregate`: the prune reads a packed column and drops rows below a derived
bound before any row is materialized. It is the vector scan with a cheaper
first stage, not a new rung; it replaces the matrix (decision 5).

## Acceptance

Same-machine p50 below 100 ms at 1,000,000 x 1024 with the companion at its
default factor, at the recall bar of decision 5; memory beyond the stored
vectors about 144 MB against the matrix's 4.1 GB. The path: a scan (128 MB,
about 27 ms of bandwidth) plus an exact rerank of up to 2 x factor x `k` rows.
Measured on Cohere v3, baseline x86-64 build with runtime POPCNT: p50 7.3-8.3 ms
at 100,000 (factors 3-24) against 94 ms (matrix) and 115 ms (value scan); 69-71
ms at 1,000,000 against 960 and 1160 ms, so the target is met; first search
4.1-4.2 s at 1,000,000 against the matrix's 6.9 s, RSS +221-227 MiB against +4
GiB. The matrix leads the value scan by 1.24x at 100,000 and about 1.2x at
1,000,000. Each step states its expected and measured p50 at 10,000 x 384,
10,000 x 1024, 100,000 x 1024 and 1,000,000 x 1024. Step 3: a no-lost-top-k
test, scalar against SIMD, the ISA gate. Step 2: estimator error, seed
determinism, the declines, build cost, PROFILE tests.

## Later references

[ADR-0780](./0780-companion-default-on.md): the default flip decision 7
deferred. The companion is on by default for a BINARY-quantized index (the
DDL default); `RELATE_VECTOR_COMPANION=off` is the escape hatch, and
non-BINARY indexes keep the exact paths.

[ADR-0786](./0786-vector-matrix-deleted.md): decision 5's deletion gate fired.
The same-VM measurement put the matrix at 1.38x (100,000 x 1024) and 1.45x
(1,000,000 x 1024) over the exact `Value` scan while costing +404 MiB and
+3,968 MiB RSS, and the default-on companion means a BINARY search never uses
it; the matrix is deleted. `RELATE_VECTOR_COMPANION=off` now selects the exact
`Value` scan for every index.

[ADR-0801](./0801-vector-companion-overfetch-default.md): decision 5's rerank
floor is 24, and the closing pass
[ADR-0784](./0784-vector-companion-rerank-guarantee.md) added is deleted. The
two-stage prune-then-exact-rerank design stands; recall is set by the
expansion width.
