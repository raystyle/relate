---
type: adr
area: cli
claim: d88b1209ab75a56ba442f40958c813d93bbc1226
date: 2026-12-08
deciders: Relate maintainers
name: 0821-bulk-import-vector-header-optional-coordinate-type
status: accepted
tags:
  - import
  - values
title: The bulk importer's vector header may omit coordinateType — an undeclared vector imports under FLOAT16
REFERENCES:
  - "[[adr/0724-bulk-import-command]]"
  - "[[adr/0736-vector-stored-precision]]"
  - "[[adr/0772-float16-default-stored-precision]]"
---

# 0821: The bulk importer's vector header may omit `coordinateType`

## Context

[ADR-0724](./0724-bulk-import-command.md) gave `relate import` Neo4j's vector
header `vector{coordinateType:T,dimensions:N}` and required both keys. Its
coordinate-type vocabulary is Neo4j's six importer names (`byte`, `short`,
`int`, `long`, `float`, `double`), which excludes the half-width families.
[ADR-0772](./0772-float16-default-stored-precision.md) makes FLOAT16 the
stored precision of a vector built without a declared kind, and names
`DEFAULT_STORED_VECTOR_KIND` (`relate-model`) as the contract that a
producer without a kind reads.

The bulk importer is the embedding-ingest path: an embedding column arrives as
a Parquet numeric list or as `;`-separated CSV text and becomes a `VECTOR`
only through its header. With both keys required the importer could never
produce a half-width vector — its vocabulary has no FLOAT16, and declaring
`float` stores four bytes per coordinate. An importing user had no way to
take ADR-0772's default.

## Decision

1. **`dimensions` stays required; `coordinateType` is optional.** The minimal
   header spelling is `vector{dimensions:N}`.
2. **Omitted, the vector stores under `DEFAULT_STORED_VECTOR_KIND`** —
   FLOAT16 today ([ADR-0772](./0772-float16-default-stored-precision.md)):
   two bytes per coordinate, each coordinate rounded to the nearest binary16
   through the one producer rule (`VectorCoordKind::coerce`). A coordinate
   that is non-finite or outside the FLOAT16 range is a rejected row with the
   typed message — no clamp and no widening.
3. **A declared `coordinateType` is honored exactly as ADR-0724 defined it**,
   and the explicit vocabulary stays Neo4j's six names. FLOAT16 and BFLOAT16
   are not added to it, and the hidden `float16-coordinate-types` preview row
   is untouched: this ADR is about an *undeclared* vector, per ADR-0772 §5.
4. **`--graph-type` names the stored kind.** An undeclared vector column
   derives `VECTOR<FLOAT16>(N)`, so the installed graph type matches the
   values the same import wrote.
5. **An integer coordinate widens to a float kind only when it is exact.**
   An `i64` the `f64` form cannot denote (past 2^53) is a rejected row under
   a float `coordinateType` — the same rule the Arrow vector reader applies
   to an integer child. This is a deliberate change from the pre-ADR
   importer, which stored the rounded value; a declared float kind stays
   exact for every value it can hold.

## Alternatives considered

- **Keep `coordinateType` required.** Rejected: the one bulk ingest path
  could never produce the default ADR-0772 defines; a user wanting
  half-width storage would wait for the preview-gated declared FLOAT16 type
  or rewrite the data.
- **Add FLOAT16 to the explicit header vocabulary instead.** Rejected: it
  diverges from Neo4j's importer names and exposes a preview-gated declared
  type through a second surface.
- **Make the omitted kind FLOAT32 for imports.** Rejected: contradicts
  ADR-0772 §1, and the kind would differ by surface.
- **A CLI flag naming the import vector kind.** Rejected: the header already
  carries the declaration; a flag would be a second spelling of the same
  decision.

## Consequences

- `relate import` diverges from `neo4j-admin`, where the coordinate type is
  required: a header copied without the key imports instead of failing, and
  the values are FLOAT16. Declaring `float` or `double` is the exact-storage
  opt-out.
- An undeclared import cannot be pushed to a Neo4j Query API target —
  `relate push` refuses FLOAT16, which has no wire `coordinatesType` — the
  same limitation a declared FLOAT16 vector already has.
- Imports that declare a kind are byte-for-byte unchanged, except that an
  integer coordinate past the exact `f64` range is now rejected instead of
  stored rounded (decision 5).
- The importer's spill and checkpoint write the FLOAT16 family the codec
  already carries ([ADR-0735](./0735-vector-compact-durable-encoding.md)).

## Open questions

None.
