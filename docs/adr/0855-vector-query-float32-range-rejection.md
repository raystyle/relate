---
type: adr
area: engine
claim: c9f6437f1442c92e6d1b075d2fe19278353dfce1
date: 2026-12-09
deciders: Relate maintainers
name: 0855-vector-query-float32-range-rejection
status: accepted
tags:
  - errors
  - executor
  - search
  - vector
title: A vector search query coordinate beyond the FLOAT32 range is an ArgumentError
REFERENCES:
  - "[[adr/0565-argument-and-procedure-error-classes]]"
  - "[[adr/0842-vector-scan-f32-accumulation]]"
---

# 0855: A vector search query coordinate beyond the FLOAT32 range is an ArgumentError

## Context

[ADR-0842](./0842-vector-scan-f32-accumulation.md) narrows a vector search
query to `f32` once per search and declines to the exact `f64` kernel when
a coordinate cannot be represented — including a finite `f64` coordinate
above `f32::MAX`. A query such as `[1.0, 2, 1.0E10 ^ 8.7]` against a vector
index therefore searched the exact way and returned rows.

Live Neo4j narrows the query vector to the index's FLOAT32 search
representation and rejects a coordinate that overflows it as non-finite,
with `ArgumentError`, on cosine and euclidean indexes alike — the same
class [ADR-0565](./0565-argument-and-procedure-error-classes.md) pins for
the other vector argument rejections. A coordinate inside the range
searches on both engines.

## Decision

- A vector index search query (`SEARCH … VECTOR INDEX` and the
  `db.index.vector.queryNodes` / `queryRelationships` procedures) is
  validated in its FLOAT32 representation: every coordinate must survive
  the canonical FLOAT32 narrowing (`VectorCoordKind::Float32.narrow_float`,
  the rule `vector()` construction and the scan's own narrowing share).
  A coordinate beyond the FLOAT32 range, positive or negative, is
  non-finite there and the search fails with `ArgumentError`, carrying
  the metric's existing finiteness message.
- The validation lives at the one query-preparation seam every search
  passes before any candidate is scored, so the bulk scan, the companion
  and the exact sweep never see such a query.
- [ADR-0842](./0842-vector-scan-f32-accumulation.md)'s decline-to-exact
  rule keeps its other arms: a nonzero query whose coordinates all
  underflow to zero in `f32` still declines the bulk path, as does an
  `f16` narrowing failure on the aarch64 cosine path. Only the
  out-of-range arm is retired, since such a query is now rejected before
  the scan.

## Consequences

- Vector search matches Neo4j for an out-of-range query coordinate: an
  `ArgumentError` instead of rows ranked by an exact `f64` sweep.
- The euclidean and cosine rejection sentences are unchanged, so the
  error text a client already matches keeps matching.
- A store whose callers searched with coordinates beyond the FLOAT32 range
  now receives an error; such a query could never match a FLOAT32-indexed
  vector at a meaningful distance.
