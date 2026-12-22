---
type: adr
area: engine
claim: 4898ee84c707d4045b653422893641a636ec5454
date: 2026-12-08
name: 0818-promoted-vector-parquet-columns
status: accepted
tags:
  - checkpoint
  - parquet
  - perf
  - storage
  - values
title: Promote vectors to typed FixedSizeList Parquet columns in wide checkpoints
REFERENCES:
  - "[[adr/0086-bounded-persistence-input]]"
  - "[[adr/0127-store-version-compatibility]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0534-wide-column-parquet-shards]]"
  - "[[adr/0553-wide-columns-are-the-parquet-checkpoint-format]]"
  - "[[adr/0735-vector-compact-durable-encoding]]"
  - "[[adr/0736-vector-stored-precision]]"
  - "[[adr/0854-legacy-store-migrates-at-first-publishing-checkpoint]]"
---

# ADR-0818: Promote vectors to typed FixedSizeList Parquet columns in wide checkpoints

## Context

Wide-column Parquet shards ([ADR-0534](./0534-wide-column-parquet-shards.md),
[ADR-0553](./0553-wide-columns-are-the-parquet-checkpoint-format.md)) promote
only four scalar types — boolean, integer, float, and string — to typed
columns. Every vector stays in the residual tagged-JSON column.
[ADR-0735](./0735-vector-compact-durable-encoding.md) replaced the
element-wise JSON spelling with a base64-encoded packed buffer, bringing disk
cost from ~19.5 B/coord down to ~5.5 B/coord for FLOAT32 and ~2.8 B/coord for
FLOAT16, but checkpoints and opens still pay the 4/3 base64 expansion,
per-row JSON object serialization/parsing, and base64 encode/decode buffers
(measured on 100k x 1024 FLOAT32: 554 MB on disk and 43.3 MiB of transient
open batches). External Arrow and Parquet readers also see an opaque JSON
string instead of a typed vector column.

## Decision

1. **Promoted vector column shape.** Extend `ColumnType` with a fixed-shape
   vector variant keyed on `(coord, family, dim)`: the declared coordinate
   kind, the stored buffer family ([ADR-0735](./0735-vector-compact-durable-encoding.md),
   [ADR-0736](./0736-vector-stored-precision.md)), and the coordinate count.
   A key promotes under the existing half-of-rows threshold and column cap
   when its non-null rows in the part share one `(coord, family, dim)` with
   `1 <= dim <= 4096`. Empty vectors (`dim == 0`), wider vectors, and keys
   mixing coordinate kind, buffer family, or dimension stay in the residual
   column without coercion.
2. **Arrow and Parquet representation.** Each promoted vector column writes
   as a nullable Arrow `FixedSizeList` of length `dim` with a non-nullable
   `item` child and one field-metadata entry (`relate.value_type` set to
   `vector-v1:<CANONICAL_NAME>`), matching the engine's Arrow surface
   vocabulary. The child element type carries the stored family at its packed
   width: `Float32` for `F32`, `Float64` for `F64`, native Arrow/Parquet
   `Float16` (2 B/coord) for `F16`, `FixedSizeBinary(2)` (2 B/coord,
   little-endian bits) for `Bf16`, `Int8`/`Int16`/`Int32`/`Int64` for integer
   kinds, and `Int64` for the `Int` family held under a float kind so full
   `i64` values (past `2^53`) round-trip losslessly. `(coord, child type)`
   maps bijectively back to `(coord, family)` on read; unknown metadata,
   nullable items, or mismatched pairings fail closed.
3. **Writer properties and bounds.** Dictionary encoding is disabled on
   promoted vector leaf columns (embedding coordinates are high-entropy;
   enabling dictionaries inflated a 10k x 384 FLOAT32 shard from 15.4 MB to
   21.6 MB and slowed writes 42x in measurement) and leaf write batching uses
   65,536 elements (5.4x faster on 16-bit FLBA columns while staying well
   inside the 1 MiB data-page target). Column statistics remain disabled as
   in [ADR-0534](./0534-wide-column-parquet-shards.md). On read, each row
   slices directly into its packed `VectorCoords` `Arc` and validates
   finiteness and range through the canonical constructor, failing closed on
   crafted values. Any derived binary companion
   ([ADR-0424](./0424-vector-binary-companion.md)) remains unserialized and
   derived on demand.
4. **Residual fallback, WAL, and versioning.** The packed base64 JSON form of
   [ADR-0735](./0735-vector-compact-durable-encoding.md) stays the residual
   representation (for unpromoted or mixed-shape rows) and the WAL/JSON
   encoding; WAL magics and JSON `value_encoding` do not change. The Parquet
   manifest wide pair advances from 7/8 to 9/10 in the version registry
   ([ADR-0127](./0127-store-version-compatibility.md)), keeping 7/8 readable
   legacy so older binaries fail closed on promoted vector columns and
   migrate-on-open rewrites v7/v8 stores to v9/v10 at open.

## Alternatives considered

- **Opaque `FixedSizeBinary(dim * width)` per row.** Measured faster at raw
  Parquet level (1-4 ms vs 7-14 ms on 10k x 384) because it avoids list
  repetition levels, but rejected because external Parquet readers (pyarrow,
  DuckDB) see raw binary blobs rather than typed fixed-size float lists.
- **Widen `Float16`/`BFloat16` to `Float32` on disk.** Rejected: doubles
  checkpoint size and read I/O for half-width vectors, contradicting
  [ADR-0736](./0736-vector-stored-precision.md).
- **Key promotion on `(coord, dim)` alone and coerce `Int`-under-float.**
  Rejected: silently corrupts exact `i64` values beyond `2^53` held under
  float kinds ([ADR-0735](./0735-vector-compact-durable-encoding.md)).

## Consequences

- Checkpoint vector size drops to within 1% of the raw packed buffer (4.01
  B/coord for FLOAT32, 2.02 B/coord for FLOAT16) and open transient batch
  memory drops ~2.7x, with zero JSON or base64 work on promoted vector rows.
- External Arrow and Parquet tools read FLOAT32, FLOAT64, FLOAT16, and
  integer vector columns directly as standard fixed-size lists (`BFloat16`
  reads as fixed-size lists of 2-byte binary patterns because Arrow lacks a
  native bfloat16 type).
- Pre-v9 Parquet stores remain readable and upgrade to v9/v10 on writable
  open; v9/v10 stores fail closed on older binaries before reading shards.
- Row-envelope accounting ([ADR-0086](./0086-bounded-persistence-input.md))
  charges each decoded promoted vector its packed coordinate byte length.

## Later references

- [ADR-0854](./0854-legacy-store-migrates-at-first-publishing-checkpoint.md)
  defers the v7/v8 to v9/v10 rewrite from open to the first publishing
  checkpoint.
