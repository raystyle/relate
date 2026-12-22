---
type: adr
area: storage
claim: 4b9f772ed8b2c7874e12081a4736a5b4185dba50
name: 0736-vector-stored-precision
status: accepted
tags:
  - perf
  - storage
  - values
title: A vector with no declared precision is stored as FLOAT16 — typed overflow error, declared FLOAT32 never narrowed, the default flips behind a recall gate
REFERENCES:
  - "[[adr/0256-vector-search-flat-scan-rewrite]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0464-float16-vector-coordinate-gate]]"
  - "[[adr/0705-vector-search-packed-matrix]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0735-vector-compact-durable-encoding]]"
---

# 0736: A vector with no declared precision is stored as FLOAT16

## Context

Relate is an in-memory engine: resident bytes per vector set how many
vectors fit, and a point of recall is worth less than a halved footprint.
Today a coordinate costs 4 bytes in memory (ADR-0706) whatever the declared
kind, because FLOAT16 and BFLOAT16 are packed as 32-bit floats; they carry
range and rounding semantics but no memory benefit. The kinds sit behind
the `float16-coordinate-types` preview row (ADR-0464).

Evidence gathered for this decision (synthetic, so weak; the benchmark
suite must settle it on real embeddings):

- Recall@10 against exact f32 search, no rerank, 10,000 vectors: FLOAT16
  1.000 (Gaussian) and 0.997-0.998 (skewed, offset); BFLOAT16 0.995-0.997
  and 0.987-0.989; FP8 E4M3 0.95 and 0.88; E5M2 0.92 and 0.74-0.78. With a
  top-100 rerank every format scores 1.000.
- Published results agree: half precision loses almost nothing on text
  embeddings; FP8 loses under 0.3% nDCG; a 10M-vector graph-index test
  shows identical recall for f32, f16 and bf16 (cited as evidence about
  precision only; Relate's search is a flat scan).
- Embedding vectors are normalized or small-magnitude in practice, far
  inside the FLOAT16 range (65504).
- Neo4j defaults to FP32 because its runtime lacks FP16. Relate carries no
  such constraint and may store lower, but data and drivers arriving from
  Neo4j speak FP32 and FP64.

## Decision

1. **FLOAT16 is the stored precision when none is declared.** A vector
   built without a declared coordinate kind (the constructor with no type,
   a bare list parameter from a driver, an import column with no vector
   type) is stored as FLOAT16: 2 bytes per coordinate resident and
   durable, one half-width family in the codec.
2. **A declared kind is honored exactly.** An explicit FLOAT32 (or FLOAT64,
   or an `Int` family) is never narrowed: it reads back the values written,
   which is the exactness contract (`is_exact`) the durable form relies on.
   Half-width storage for declared FLOAT32 data is an explicit storage
   choice made on the **property**, never inferred and never per index:
   the stored value is what shrinks, so every reader and any companion sees
   one precision. Search is a flat scan with an optional companion
   (ADR-0256, ADR-0424); nothing here assumes an approximate-neighbor
   index.
3. **Overflow is a typed error.** An input coordinate outside the FLOAT16
   range, or non-finite, fails with the existing typed inexact-coordinate
   error. There is no silent clamp, no saturation, and no silent widening
   to a wider family; the caller declares a wider kind instead.
4. **The default flips only behind a measured gate.** The behavior of 1
   ships when the benchmark suite shows, on real embeddings at 100,000 and
   1,000,000 vectors: recall@10 against exact f32 of at least 0.99 without
   rerank for FLOAT16, no filtered-search regression, and a scan-speed
   check on the converting row kernel on aarch64 and x86. The 0.99 floor is
   the accepted bar for a default. Until then the
   no-declaration default stays FLOAT32 and the ADR's other decisions
   (native half-width family, typed overflow) ship behind the existing
   preview row.
5. **Native half-width families.** Declared FLOAT16 and BFLOAT16 become
   real 2-byte families in `VectorCoords`, written with the half-width
   tags the compact codec reserves; widening to 32-bit on read is
   lossless, so serving to FP32 clients and the JSON form stay exact.
6. **The scan reads 16-bit rows or the packed copy goes.** ADR-0705's
   packed f32 matrix keeps a 4-byte copy and would cancel the saving; it
   either scores 16-bit rows with a converting load or is retired by the
   matrix decision. The binary companion (ADR-0424) reranks from the
   FLOAT16 rows; a rerank is called full precision only for the stored
   family's precision, and a declared-FLOAT32 vector reranks from FLOAT32.
7. **FP8 is an opt-in tier, never the only copy.** Its coarseness (5-25
   points of raw top-10 overlap on the synthetic data) needs a rerank
   source; it is a companion tier beside the flat scan, not a stored type,
   and is not enabled here. Whether FP8 ever becomes a declared type is
   deferred future work: the codec keeps its tags reserved and no declared
   FP8 type is added now.

## Alternatives considered

- **BFLOAT16 as the default.** Rejected: it keeps FP32's range, which
  matters for unnormalized data but little for embeddings, and costs three
  mantissa bits (recall 0.987-0.997 against 0.997-1.000 here). It stays a
  declarable kind.
- **FLOAT16 default with automatic per-property widening on overflow.**
  Rejected: a value whose family changes with its content makes stored
  width unpredictable and the typed error is the honest contract; a rare
  out-of-range input is a user declaration problem, not an engine one.
- **FLOAT32 default, half-width opt-in only.** Rejected as the end state:
  it forgoes the largest cheap memory saving, but it is the interim state
  until the gate in 4 passes.
- **Silent narrowing of declared FLOAT32 input.** Rejected: values change
  on round trip and the durable-form exactness guard is meaningless.
- **A per-index half-width option.** Rejected: an index holds a derived
  copy, so the 32-bit property stays resident beside it and memory grows
  instead of shrinking; only the property's own stored width saves bytes.
- **A derived half-width copy beside the 32-bit value.** Rejected: it adds
  bytes instead of saving them.

## Consequences

- Vectors default to half the resident bytes and a quarter of the stored
  text once the gate passes; recall cost is the measured one.
- Imports from FP32 sources narrow on the default path only when no kind is
  declared; faithful FP32 import declares FLOAT32 and a loader option names
  the choice.
- A user-visible default changes at the flip, so the flip lands with a
  changelog entry and the declared-type documentation.

## Open questions

None.

## Later references

- [ADR-0772](./0772-float16-default-stored-precision.md) flips the
  no-declaration default to FLOAT16 and turns §4's measured gate into a
  rollback condition; the other decisions here are unchanged.
