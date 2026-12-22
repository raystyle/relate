---
type: adr
area: storage
claim: a30646d8ac74149529298c23f49a685bd361dc70
date: 2026-12-08
deciders: Relate maintainers
name: 0822-embedding-producer-default-precision
status: accepted
tags:
  - dialect
  - perf
  - storage
  - values
title: An embedding written through a vector producer is stored at the default half-precision kind — a list write stays a list
REFERENCES:
  - "[[adr/0042-graph-memory-limit]]"
  - "[[adr/0177-bolt-parameter-conversion]]"
  - "[[adr/0272-bolt-path-struct]]"
  - "[[adr/0464-float16-vector-coordinate-gate]]"
  - "[[adr/0699-compat-callables]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0736-vector-stored-precision]]"
  - "[[adr/0772-float16-default-stored-precision]]"
  - "[[adr/0780-companion-default-on]]"
  - "[[adr/0821-bulk-import-vector-header-optional-coordinate-type]]"
  - "[[adr/0842-vector-scan-f32-accumulation]]"
---

# 0822: An embedding written through a vector producer is stored at the default half-precision kind

## Context

The documented embedding flows store a `LIST<FLOAT>` property: the vector
guide's list literal, a driver's list parameter, and the
`db.create.setNodeVectorProperty` compat body — the neo4j-graphrag writer
([ADR-0699](./0699-compat-callables.md)). A list coordinate is a full value
enum in a `Vec`: 48 bytes resident. A packed vector coordinate is 4 bytes
(FLOAT32) or 2 (FLOAT16) ([ADR-0706](./0706-vector-packed-coordinates.md)).
Measured on the engine at 100,000 x 768, process footprint after open is
5,093 MB for lists, 996 MB for FLOAT32 and 394 MB for FLOAT16 vectors; the
ADR-0042 logical charge reads 646 / 339 / 185 MB, under-reporting a list
coordinate by six (8 charged against 48 resident).

[ADR-0772](./0772-float16-default-stored-precision.md) makes FLOAT16 the
stored kind of a vector that declares none. Two producers now build that
undeclared kind: an Arrow column carrying the legacy `vector-v1` marker,
and `relate import` with a `vector{dimensions:N}` header
([ADR-0821](./0821-bulk-import-vector-header-optional-coordinate-type.md)).
The remaining gap is the embedding written as a list — the vector guide's
list literal, a driver's list parameter and the compat write — and the
`vector()` constructor itself, which still requires its kind. The declared
FLOAT16/BFLOAT16 types stay a hidden preview row
([ADR-0464](./0464-float16-vector-coordinate-gate.md)).

## Decision

1. **The constructor's kind is optional.** `vector()` accepts two
   arguments; an omitted kind is `DEFAULT_STORED_VECTOR_KIND` — FLOAT16
   today ([ADR-0772](./0772-float16-default-stored-precision.md) §1) — and a
   declared kind is honored exactly. The grammar already parses the
   two-argument call — the arity contract rejects it — so this is a
   contract change, not new syntax. Neo4j rejects the two-argument form;
   this is a deliberate dialect superset, not a compat claim.
2. **The compat vector writes build a vector.** Both
   `db.create.set*VectorProperty` bodies store their property through the
   two-argument constructor, so the GraphRAG write stores a `VECTOR` of the
   default kind instead of a list.
3. **A list write stays a list.** `SET`, `CREATE` and import store the
   value they are given; the engine never infers a property's stored type
   from a vector index, a reader's expectation or a later DDL
   ([ADR-0736](./0736-vector-stored-precision.md) §2: the choice is made on
   the property, never inferred).
4. **The ingest guidance names the producer and the kind.** The vector
   guide and the CLI skill reference present the two-argument constructor
   for embeddings and name FLOAT16 as the stored default; list storage
   stays the shape for data used as a list, and existing lists convert
   through an explicit property rewrite.
5. **Coordinates round at ingest.** A vector built without a declared kind
   stores through [ADR-0772](./0772-float16-default-stored-precision.md) §3:
   each coordinate rounds to the nearest binary16 (nearest-even), a
   non-finite or out-of-range coordinate is the typed error, and a declared
   FLOAT32 stays exact.

## Alternatives considered

- **Narrow a list written to a vector-indexed property.** Same measured
  saving; rejected: a plain write's stored type would depend on DDL order,
  data written before the index would stay a list, and the rewrite is
  invisible at the write.
- **Rewrite lists at `CREATE VECTOR INDEX`.** Same saving for existing
  data; rejected: DDL would write data (a long statement, a mixed-type
  window) and retype a property the user never asked to retype.
- **A coordinate-less `VECTOR` property type constraint that coerces at
  write.** Rejected: property type constraints require coordinate type and
  dimension and validate rather than coerce; graph types carry no vector
  property types.
- **Pack list coordinates in place, keeping the list type.** Rejected
  here: every list operation and surface gains a packed case — the
  representation change [ADR-0706](./0706-vector-packed-coordinates.md)
  avoided with a distinct value type.
- **Keep the compat write storing a list.** Rejected: the GraphRAG path
  stays at 48 bytes per coordinate, the measured 5,093 MB at this size.

## Consequences

- The GraphRAG embedding costs 2 bytes per coordinate resident instead of
  48; process footprint at 100,000 x 768 falls from the list's 5,093 MB to
  the FLOAT16 vector's 394 MB class.
- The property's Cypher type becomes `VECTOR`: list indexing and
  concatenation reject, `IS :: LIST<FLOAT>` is false, and `properties()`
  carries a vector.
- Bolt keeps its documented vector result encoding — a literal string
  ([ADR-0177](./0177-bolt-parameter-conversion.md) §7,
  [ADR-0272](./0272-bolt-path-struct.md)) — unchanged by this ADR, so a
  query that returned a list of floats now returns that string; the native
  encoding stays open (see Open questions).
- Coordinates round at ingest ([ADR-0772](./0772-float16-default-stored-precision.md)
  §3); a declared FLOAT32 remains the exact-storage opt-out.
- The exact `Value` scan widens every stored coordinate: before the
  half-width kernel a FLOAT16 property scanned at 236 ms against 56 ms for
  FLOAT32 at 100,000 x 768 — about 4.9x on the same-VM bench. With
  [ADR-0842](./0842-vector-scan-f32-accumulation.md)'s accumulation kernel
  the gap is host-dependent. On aarch64 it measures 1.09-1.11x (cosine)
  and 1.14-1.16x (euclidean) against FLOAT32. On x86-64 (AVX2, 100,000 and
  1,000,000 x 1024, same VM) the FLOAT16 exact scan costs 1.75x (cosine:
  890.8 against 509.6 ms at 1,000,000) and 1.52x (euclidean: 714.6 against
  469.2 ms) of FLOAT32. The default BINARY companion that reranks a
  bounded set measures 1.00x on both
  ([ADR-0780](./0780-companion-default-on.md)). The exact-scan gap is
  closed on aarch64 and open on x86-64; a declared FLOAT32 remains the
  choice for a workload bound by the exact scan.

## Open questions

- **The Bolt read encoding of a `VECTOR`.** A vector result is a literal
  string today ([ADR-0177](./0177-bolt-parameter-conversion.md) §7,
  [ADR-0272](./0272-bolt-path-struct.md)); this ADR leaves that encoding
  unchanged. The Bolt specification carries a native Vector struct
  (`0x56`), and moving a result to it is a separate surface decision with
  its own ADR — not decided here.
