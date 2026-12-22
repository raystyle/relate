---
type: adr
area: storage
claim: 509f5795017cb460c73c70a157e5599edeb9aaae
date: 2026-12-03
deciders: Relate maintainers
name: 0772-float16-default-stored-precision
status: accepted
tags:
  - perf
  - storage
  - values
title: FLOAT16 is the stored precision for a vector that declares no kind — the ADR-0736 gate becomes a measured rollback
REFERENCES:
  - "[[adr/0705-vector-search-packed-matrix]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0735-vector-compact-durable-encoding]]"
  - "[[adr/0736-vector-stored-precision]]"
  - "[[adr/0756-hidden-preview-rows]]"
---

# 0772: FLOAT16 is the stored precision for a vector that declares no kind

## Context

[ADR-0736](./0736-vector-stored-precision.md) decided that a vector built
without a declared coordinate kind is stored as FLOAT16, and put that
behavior behind a measured gate: until the benchmark suite showed recall@10
of at least 0.99 against exact f32 on real embeddings at 100,000 and
1,000,000 vectors, the no-declaration default stayed FLOAT32 (ADR-0736 §4).
The native half-width families and the typed overflow error shipped ahead of
the gate; the default did not.

Relate is an in-memory engine, and resident bytes per vector set how many
vectors fit; the memory-first priority that motivated ADR-0736 is the reason
the default is worth taking now. The evidence available is positive but
small: a 10,000 x 384 synthetic corpus shows top-10 overlap against the
FLOAT32 store of 1.000 for FLOAT16 and 0.997 for BFLOAT16 (Gaussian) and
0.999 / 0.990 (clustered, offset); the real-embedding measurement at 100,000
and 1,000,000 has not been recorded in the repository. Keeping the gate as a
precondition leaves the largest cheap memory saving deferred indefinitely.

No producer in the tree omits a coordinate kind today: the `vector()`
constructor requires its third argument, the importer's
`vector{coordinateType:…,dimensions:N}` header requires the kind, a driver's
typed vector and an Arrow vector marker carry it, and a list column with no
vector header is a LIST, not a vector. So the constant is the contract the
first undeclared producer reads, and flipping it is a one-line change with no
behavior change for any current input.

## Decision

1. **FLOAT16 is the stored precision when no kind is declared.** A producer
   that builds a vector without naming a coordinate kind stores it under
   FLOAT16 — two bytes per coordinate resident and durable, one half-width
   family in the codec (ADR-0735, ADR-0736 §5).
2. **A declared kind is honored exactly.** An explicit FLOAT32, FLOAT64 or
   `Int` family is never narrowed: it reads back the values written, the
   exactness contract (`is_exact`) the durable form relies on. Half-width
   storage of declared FLOAT32 data is a choice made on the property, never
   inferred.
3. **Overflow is the typed error.** A coordinate outside the FLOAT16 range, or
   non-finite, fails with the existing typed inexact-coordinate error; no
   clamp, no saturation, no silent widening to a wider family.
4. **The ADR-0736 §4 gate becomes a measured rollback.** The real-embedding
   recall@10 measurement (0.99 floor against exact f32 at 100,000 and
   1,000,000 vectors, plus the scan-speed check) is a benchmark-suite
   verification, not a precondition for this default. If it shows recall@10
   below 0.99, the rollback is the one-line flip of
   `DEFAULT_STORED_VECTOR_KIND` back to FLOAT32 — a new ADR, not an edit of
   this one.
5. **The declared FLOAT16 / BFLOAT16 types stay gated.** This default is about
   an *undeclared* vector; the `FLOAT16` / `BFLOAT16` coordinate types remain
   the hidden preview row of [ADR-0464](./0464-float16-vector-coordinate-gate.md)
   and [ADR-0756](./0756-hidden-preview-rows.md), unchanged here.

## Alternatives considered

- **Keep ADR-0736 §4's gate as a precondition.** Rejected: the measurement is
  not recorded, and the memory saving is the point of the engine; a rollback
  trigger preserves the safety the gate was for without deferring the default.
- **Narrow a declared FLOAT32 to half width.** Rejected: values change on
  round trip and the durable-form exactness guard becomes meaningless
  (ADR-0736 §2).
- **Automatic per-property widening on overflow.** Rejected: a value whose
  stored family changes with its content makes width unpredictable; the typed
  error is the honest contract.
- **Flip the default without a record.** Rejected: an accepted ADR's condition
  is not weakened by an undocumented edit.

## Consequences

- An undeclared vector costs half the resident bytes and half the stored
  bytes; every current producer names its kind, so no current input changes.
- The docs and the changelog say FLOAT16, and a declared FLOAT32 remains the
  way to keep exact f32 precision.
- The benchmark suite owns the real-embedding recall and scan-speed check; a
  sub-0.99 result is a documented rollback, owned by a later ADR.

## Open questions

None.

## Later references

- [ADR-0821](./0821-bulk-import-vector-header-optional-coordinate-type.md)
  makes the bulk importer's `coordinateType` optional, so an import can take
  this ADR's default; the decisions here are unchanged.
