---
type: adr
area: engine
claim: bd1e3a13a221e95f82c15d98c1f9bde9e138a92e
date: 2026-12-01
deciders: Relate maintainers
name: 0747-cyphervalue-uuid-variant
status: accepted
tags:
  - result-metadata
  - values
title: CypherValue carries the UUID kind — the reserved column-type name goes live
REFERENCES:
  - "[[adr/0120-ontology-document-persistence]]"
  - "[[adr/0181-typed-query-api-wire-for-pull]]"
  - "[[adr/0219-python-parameter-conversion]]"
  - "[[adr/0224-result-column-types]]"
  - "[[adr/0327-engine-statement-scoped-bytes-value]]"
  - "[[adr/0502-typed-c-abi-v2]]"
---

# 0747: CypherValue carries the UUID kind

## Context

The engine's runtime `Value` has carried `Uuid(u128)` since the UUID value
type landed: `uuid()` / `randomUUID()` construct them, they store as node
and relationship properties, and the WAL's tagged encoder and the Parquet
residual column already persist them (`t: "uuid"`).

`CypherValue` — the model enum every non-Bolt surface renders through — has
no Uuid variant. `value_to_cypher` crosses a UUID as its hyphenated STRING,
so:

- the HTTP typed response tags every UUID and UUID property `STRING` where
  real Neo4j tags `UUID`, and a pushed-then-pulled UUID property lands as
  STRING — the round trip loses the kind at the response half;
- the JSON and markdown checkpoint codecs degrade a UUID property to STRING
  on disk: a store checkpointed in those formats and reloaded reports
  `STRING` where it reported `UUID` (the WAL and Parquet paths keep it);
- the C ABI, Python, WASM, CLI and recordings render UUIDs as strings with
  no kind to carry, and a Python `uuid.UUID` parameter binds as STRING —
  so it never equals a stored UUID property.

[ADR-0224](./0224-result-column-types.md) reserved the `UUID` column-type name for exactly this.
[ADR-0327](./0327-engine-statement-scoped-bytes-value.md) made the parallel bytes decision the other way — engine variant, no
model variant — because no non-Bolt surface could produce a byte array;
UUIDs differ: the typed HTTP request binds them, Neo4j's typed responses
tag them, and they persist.

## Decision

1. **The variant.** `CypherValue::Uuid(u128)`; `value_to_cypher` and
   `cypher_to_value` cross it losslessly, and both `column_type_kind`
   tables classify it — the reserved `UUID` name goes live; the 18-name
   set is unchanged. The canonical hyphenation and strict RFC-4122 parse
   helpers move to the model crate (the lowest shared home) with the
   engine crate keeping the public paths.
2. **Rendering.** The canonical lowercase hyphenated string wherever a
   UUID renders as text: Display (bare, unquoted), table, CSV, plain JSON,
   and the ADR-0223 wire JSON — a UUID's wire form is its string, so the
   golden fixtures gain the case and the recording format is unchanged.
   The Cypher literal keeps the engine's `uuid('…')` spelling. The typed
   HTTP response tags `UUID`.
3. **Durability.** The `__type` checkpoint bridge (JSON and markdown
   codecs) gains a `uuid` tag, strict on decode. `value_encoding` 6 = the
   v2 property codec plus that tag, stamped only when the checkpoint's
   content crossed a UUID — format follows content, the [ADR-0120](./0120-ontology-document-persistence.md) §8
   pattern: an older binary meeting the tag would silently decode a user
   MAP (the unknown-tag fallback), and the marker refuses it closed at the
   gate instead. The ontology dimension still rides content probing; 6
   outranks it. The marker lands as 6, not 4 as first proposed:
   [ADR-0735](./0735-vector-compact-durable-encoding.md) claimed 4 and 5 for the packed-vector pair
   between this decision's acceptance and its implementation, so the
   composed vocabulary is 1–6 and the first marker past it (7) stays the
   gate's refusal frontier. The WAL and Parquet paths already carry
   UUIDs — unchanged.
4. **Surfaces.** A surface carries the kind where it can express it: the
   C ABI gains `RELATE_V_UUID` with the string accessor serving the
   hyphenated text, and every language client reads it into its natural
   UUID type (string where the platform has none); Python parameters bind
   `uuid.UUID` as the UUID kind and results return `uuid.UUID`; Arrow
   maps UUID to the self-describing fallback column. Bolt stays STRING —
   the pinned protocol has no UUID wire type.

## Alternatives considered

- **Keep the STRING crossing; tag `UUID` at the HTTP edge by sniffing the
  string shape** — rejected: recognizing a UUID by its string shape is the
  stringly-typed discrimination this codebase bans, and the checkpoint
  type loss stands.
- **Statement-scoped UUIDs (the [ADR-0327](./0327-engine-statement-scoped-bytes-value.md) bytes shape: refuse UUID
  properties)** — rejected: the dialect already stores them and the WAL
  and Parquet already persist them; outlawing stored UUIDs regresses
  shipped behavior.
- **Add the tag without a marker bump** — rejected: the unknown-tag
  fallback decodes `{"__type":"uuid", …}` as a user MAP on an older
  binary — the silent misread the marker gate exists to prevent.
- **A structured wire form for UUIDs** — rejected: it changes the
  recording format and every recipe's recorded results with it, to carry
  a fact the column type, the FFI kind and the typed tag already carry.

## Consequences

- `CypherValue` matches stop compiling until every arm exists — the point
  of the variant; the compile-forcing sites are the rollout.
- The C ABI enum is additive (18); an older client reports the unknown
  kind as its defined unsupported-value error, never undefined behaviour.
- A Python `uuid.UUID` parameter stops binding as STRING — the changelog
  and the Python docs carry the change ([ADR-0219](./0219-python-parameter-conversion.md) keeps a Later
  references note).
- A UUID renders bare where it rendered quoted (table, CSV); recordings
  without UUIDs are byte-identical.
- The Python bundled skill and the CLI skill-bundle client references
  update in the same change (the bundled-skill rule).
