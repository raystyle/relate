---
type: adr
area: engine
claim: 2847b64aa998f85a3c271c8bbc24a45ad959c8ec
date: 2026-12-13
deciders: Relate maintainers
name: 0915-byte-array-properties
status: accepted
tags:
  - values
  - storage
title: Byte arrays can be stored as node and relationship properties
REFERENCES:
  - "[[adr/0042-graph-memory-limit]]"
  - "[[adr/0059-wal-redo-typed-payloads]]"
  - "[[adr/0086-bounded-persistence-input]]"
  - "[[adr/0120-ontology-document-persistence]]"
  - "[[adr/0224-result-column-types]]"
  - "[[adr/0327-engine-statement-scoped-bytes-value]]"
  - "[[adr/0328-bolt-bytes-parameters-round-trip]]"
  - "[[adr/0747-cyphervalue-uuid-variant]]"
---

# 0915: Byte arrays can be stored as node and relationship properties

## Context

[ADR-0327](./0327-engine-statement-scoped-bytes-value.md) gave the engine a byte-array value, `Value::Bytes(Arc<[u8]>)`, and
made it statement-scoped on purpose: it enters as a parameter (Bolt
PackStream Bytes, [ADR-0328](./0328-bolt-bytes-parameters-round-trip.md)), flows through expressions and returns in a
result, but storing it as a node or relationship property fails with
`TypeError` before any write. The reason recorded then was that
persistence needs WAL, snapshot and checkpoint codec work and a decision on
the public model value. That work is now the gap users hit: Neo4j stores
byte arrays as properties, so a graph holding one cannot be written to
Relate, `relate pull` of such a graph cannot complete, and a driver that
writes `bytes` gets a type error.

What Neo4j does today (live probe, Neo4j 2026.11.0, Python driver, one
node and one relationship):

- `CREATE (:B {b: $b})` with a byte array stores it, and the read back
  returns the same bytes; the empty array stores and reads back empty;
  relationship properties behave the same.
- `valueType(n.b)` reports `LIST<INTEGER NOT NULL> NOT NULL`, `size(n.b)`
  is the length, `n.b = $b` and `n.b < $b` evaluate byte-wise, and
  `toString(n.b)` returns `[]` (the ADR-0327 rejection of `toString` on
  bytes stays Relate's own choice and is not part of this decision).
- A list of byte arrays, or a list of lists of integers, is refused:
  `Neo.ClientError.Statement.TypeError`, "Collections containing
  collections can not be stored in properties."
- A range index over the property can be created and an equality lookup
  returns the node.

The engine already has everything but the storage rules: the in-memory
value, equality, hashing, ordering, the `BINARY` column type name
([ADR-0224](./0224-result-column-types.md)) and memory accounting
([ADR-0042](./0042-graph-memory-limit.md): a 16-byte header plus the length).

## Decision

1. **Storable.** A byte array is a valid node or relationship property
   value, including the empty array. The statement-scoped refusal in
   `check_property_value` goes away for a top-level byte array; CREATE,
   MERGE, `SET n.p`, `SET n = map` and `SET n += map` keep sharing that one
   check. A list holding a byte array, at any depth, is still refused, with
   Neo4j's own message and the `TypeError` code ("Collections containing
   collections can not be stored in properties."), because that is what
   Neo4j answers for a list of arrays. Every other [ADR-0327](./0327-engine-statement-scoped-bytes-value.md) value
   semantic is unchanged: byte-wise equality, hashing and ordering,
   `valueType` as a list of integers, the `BINARY` column stamp, no Cypher
   literal.
2. **Durability, format follows content.** The WAL typed payloads
   ([ADR-0059](./0059-wal-redo-typed-payloads.md)) carry a byte array as a length-prefixed payload under a new
   tag. The `__type` checkpoint bridge (JSON, markdown, folder and vortex
   codecs, and the Parquet residual column) gains a `bytes` tag whose value
   is standard base64 with padding, strict on decode. The `value_encoding`
   marker advances to the next unused value (7 at the time of writing; the
   number is fixed when the implementation lands) and is stamped only when
   the checkpoint's content holds a byte array, exactly as [ADR-0747](./0747-cyphervalue-uuid-variant.md) did for
   UUIDs: an older binary that met the tag would decode a user MAP (the
   unknown-tag fallback), and the marker makes it refuse the store at the
   gate instead. Content without bytes keeps its present marker, so stores
   that never use the feature stay readable by every older binary. A
   promoted Parquet column for a type-pure bytes key is a later
   optimization, not part of this decision.
3. **The model value.** `CypherValue` gains `Bytes(Arc<[u8]>)`;
   `value_to_cypher` and `cypher_to_value` cross it losslessly, replacing
   the [ADR-0327](./0327-engine-statement-scoped-bytes-value.md) list-of-integers crossing for every surface that can express
   the kind. The wire JSON renders it as base64 under the `BINARY` column
   type; the typed HTTP response uses the encoding Neo4j's typed Query API
   uses for byte arrays (to be confirmed against the live server in the
   implementation slice). The C ABI gains `RELATE_V_BYTES` with a
   pointer-and-length accessor, and each client reads it into its natural
   byte type (Python `bytes`, JavaScript `Uint8Array`, Java `byte[]`, Go
   `[]byte`, Swift `Data`, .NET `byte[]`; Arrow `LargeBinary`). Parameters
   from those surfaces bind the same types as bytes. Bolt already carries
   PackStream Bytes both ways and does not change. The surface reference
   docs, the Python bundled skill and the CLI skill-bundle client
   references update in the same change.
4. **Memory and layout.** A stored byte array is charged by its real
   payload, header plus length, as today. In the current property record it
   is the shared payload behind `Value::Bytes`; a packed per-node property
   record, if one is adopted, stores it as a length-prefixed blob under its
   own type tag, no new machinery beyond what a string needs. A property
   value obeys the same size ceiling as a string
   ([ADR-0086](./0086-bounded-persistence-input.md)).
5. **Indexes.** A byte-array value is not entered in a range or equality
   index in this slice: it follows the existing declined-kind path, so a
   predicate over such a property is answered by scan and stays correct.
   Creating an index over a key that holds bytes is accepted, as on Neo4j.
   Range and ordered access over bytes is low priority: when a workload
   asks for it, a byte array is treated like a string, a byte-wise ordered
   key through the string index path, with no byte-specific comparator.
   That admission is a later slice and not part of this decision.
6. **Errors.** The `TypeError` text and the `50N42` status the issue
   reported only apply to the remaining refusal (a list holding bytes) and
   use the same typed error and the same message Neo4j gives.

## Alternatives considered

- **Keep bytes statement-scoped.** Zero work. Rejected: it blocks any
  Neo4j graph with byte arrays from loading, `relate pull` included, and it
  is the one value kind the dialect stores everywhere else.
- **Persist as a list of integers.** No new tag and no model variant.
  Rejected: each byte becomes a full value slot (32 bytes in memory), the
  type is lost on read back, and a round trip through Bolt would not return
  bytes.
- **Persist as a base64 string.** Cheap to build. Rejected: the stored
  type becomes STRING, equality against a bytes parameter never matches,
  and size accounting and `valueType` are wrong.
- **No `CypherValue` variant (the [ADR-0327](./0327-engine-statement-scoped-bytes-value.md) position).** Rejected now that
  the value persists and `relate pull`/`push` and every typed surface cross
  it; the reasoning in [ADR-0747](./0747-cyphervalue-uuid-variant.md) for UUIDs applies unchanged.
- **Allow a list of byte arrays.** Rejected: Neo4j refuses it, and a
  graph Relate accepted but Neo4j could not take back would break push.
- **Skip the marker bump.** Rejected for the reason [ADR-0747](./0747-cyphervalue-uuid-variant.md) gives: the
  unknown-tag fallback silently misreads the value on an older binary.

## Consequences

- The WAL typed payloads, the checkpoint bridge and every codec that
  reads tagged values grow a `bytes` case; the places that today fail
  loudly on bytes ("byte array is not a persistence property") become the
  encode path, and a codec that cannot represent them fails the open of
  the store rather than dropping data.
- `CypherValue` is a public enum: exhaustive matches in embedders stop
  compiling until they add the arm, and the C ABI kind enum grows by one
  (an older client reports the unknown kind through its defined
  unsupported-value error).
- Python `bytes` and the other clients' byte types stop crossing as lists
  of integers once a store holds them; the changelog and the surface docs
  carry the change.
- A store that holds a byte array needs a binary new enough to read the
  marker; one that holds none is unaffected.
- Property tests over the storage codecs, the WAL redo path and the
  surface bridges gain a byte-array generator, and a differential test
  against Neo4j covers store, read back, equality, ordering and the
  list refusal.

## Later references

[ADR-0327](./0327-engine-statement-scoped-bytes-value.md) decision 3 (statement-scoped) and decision 4 (the
list-of-integers crossing) are superseded by this ADR once it is accepted.

[ADR-0986](./0986-byte-arrays-are-range-indexed-by-their-bytes.md) replaces decision 5: a byte-array property under a range
index is entered by its bytes, equality predicates use an index seek, and the key-size cap applies. Ordered comparisons stay
a scan.
