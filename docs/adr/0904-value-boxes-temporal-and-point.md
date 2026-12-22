---
type: adr
area: engine
claim: 3bf336d67b4467767e48cbec5d091c57628c9d86
date: 2026-12-12
name: 0904-value-boxes-temporal-and-point
status: accepted
tags:
  - memory
  - perf
  - values
title: Value boxes its Temporal and Point variants
REFERENCES:
  - "[[adr/0042-graph-memory-limit]]"
  - "[[adr/0683-civil-zoned-datetimes]]"
  - "[[adr/0706-vector-packed-coordinates]]"
---

# 0904: Value boxes its Temporal and Point variants

## Context

`relate_core::Value` is the engine's in-memory Cypher value: every
property slot, every row slot, and every relationship payload carries it
inline, so its size multiplies by the property and relationship counts of
the stored graph. A root-cause analysis of a 5.4M-node StackOverflow
store (588 MB on disk, 10.8 GB resident, 47.9M property slots) put node
property records at ~823 B per node: each `CompactProps` value slot
reserves the full `Value` stride whatever the stored value, and the
relationship version record strides at the size of
`Payload::Triple { id: Arc<str>, amount: Value, ts: i64 }` even for
relationships with no properties.

`Value` measures 48 bytes today (aarch64 and x86-64 alike; the
`Temporal` variant's 48 bytes pin it, guarded by the pinned size test in
`temporal/tests_civil_zoned.rs`). `Temporal` is 48 because its
`DateTime` variant (`NaiveDateTime` + offset + optional zone spelling)
is 40 and the `Duration` variant's `i128` lifts the enum's alignment to
16. The per-variant size table (bytes, `size_of`):

| Variant payload        | Size | After this change |
| ---------------------- | ---- | ----------------- |
| `Temporal`             | 48   | 8 (`Box`)         |
| `Point(PointValue)`    | 40   | 8 (`Box`)         |
| `Vector { .. }`        | 32   | 32                |
| `String`/`Bytes`/`Uuid`| 16   | 16                |
| `List`/`Map`/`Node`/…  | 8    | 8                 |
| **`Value`**            | **48**| **32**           |

The boxing precedent is [ADR-0683](./0683-civil-zoned-datetimes.md):
`Temporal::CivilZoned` is boxed precisely so `Temporal` — and every
row's `Value` with it — does not grow past the `DateTime` footprint.
[ADR-0706](./0706-vector-packed-coordinates.md) shrank the `Vector`
variant the same way (packed `Arc` slices instead of
`Arc<Vec<Value>>`). This change applies the same lever one level up. It
is a stopgap at the value-layout level: a typed/columnar property store
is being considered separately and would subsume the per-slot stride
question entirely.

## Decision

`Value::Temporal` carries `Box<Temporal>` and `Value::Point` carries
`Box<PointValue>`; `Value` drops from 48 to 32 bytes, with `Vector` the
next pinning variant. Concretely:

- **Layout** — the variants become `Temporal(Box<Temporal>)` and
  `Point(Box<PointValue>)`. Rust match ergonomics do not dereference
  through `Box`, so the nested `Value::Temporal(Temporal::…)` and
  `Value::Point(PointValue { … })` patterns are restructured (bind the
  box, match `&**t`); constructions box explicitly. The `Temporal` and
  `PointValue` types themselves are unchanged: the temporal module's
  own exhaustive matches, its arithmetic and its parse paths, and the
  spatial domain code are untouched.
- **Pinned sizes** — the existing pin keeps `Temporal` at 48; a new
  pin asserts `Value` is 32, so the next variant that would re-grow
  the enum fails loudly instead of silently re-inflating every
  property slot.
- **Accounting** — the memory account (`memory/account.rs`,
  `prop_vec_heap`), the graph accounting strides
  (`node_version_stride`/`rel_version_stride`) and the workspace
  buffer charges all derive from `size_of::<Value>()`, so they follow
  the new layout with no table to re-derive; the heap census measures
  actuals. The three hand-written per-variant heap charges do not
  derive from `size_of` and gain the boxed payload explicitly:
  `workspace::owned_heap`, the retained-set walk's `note_value`, and
  the datetime construct memo's `RetainedHeap for Value` (which also
  learns the `CivilZoned` fields box and zone). Calibration tests
  whose row counts sit on a byte cap are re-derived where the smaller
  slot shifts them.
- **No format or wire impact** — the WAL, the JSON and Parquet
  checkpoint codecs, the Bolt PackStream encoding, the C ABI and the
  Arrow bridge all encode a value logically, by variant; none
  serializes the enum's bytes. A boxed `Temporal` or `Point` encodes
  byte-for-byte identically to an inline one, so existing stores,
  checkpoints, WAL segments and wire clients are unaffected. The
  temporal logical-byte charge
  ([ADR-0042](./0042-graph-memory-limit.md)) is semantic and stays
  24 bytes.
- **Cost** — one heap allocation per temporal or point value and one
  pointer chase per access. Temporal and point values are a small
  share of property slots in the measured workloads; the change is
  gated on the query-latency suite before/after plus explicit
  temporal-heavy and spatial (point construction, distance, bbox
  seek) queries, and on a re-measured open (RSS and census) of the
  5.4M-node store.

## Alternatives considered

- **Box `Temporal` only (`Value` → 40 B).** `PointValue` would pin the
  enum at 40. Rejected: the point box is the same one-rule change
  ("a variant whose payload outgrows the target footprint is boxed"),
  point values are rare beside the property-slot counts at stake, and
  landing both halves together saves a second ~500-site mechanical
  pass. The spatial read path pays the indirection; the latency gate
  measures it explicitly.
- **Box `Vector` as well (`Value` → 16 B).** Rejected: vector reads
  are the ANN hot path, the coordinates are already packed behind an
  `Arc` ([ADR-0706](./0706-vector-packed-coordinates.md)), and the
  rung buys 16 bytes only where no vector property is stored.
  Recorded as the next lever, separately reviewable.
- **Box `Temporal`'s `DateTime` and `Duration` sub-variants instead**
  (`Temporal` → 24 B, `Value` → 32 B with `Point` also boxed).
  Reaches the same `Value` size, but splits the boxing policy across
  two levels and rewrites the temporal module's own exhaustive
  matches — the hot arithmetic, relations and component code — rather
  than the shallower `Value::Temporal(…)` call sites. Boxing at the
  `Value` boundary is one rule applied at one level.
- **Exact-fit property vectors first.** The pow2 reservation of
  `CompactProps` value vectors is an independent lever on the same
  memory (it changes how much is reserved, not the slot stride) and
  lands separately; it does not shrink the stride this ADR shrinks.
- **Do nothing.** The in-memory graph stays ~20x the on-disk size at
  this store's shape, and the largest stores swap on open.

## Consequences

- `Value` is 32 bytes: the `CompactProps` value slot heap drops 48 →
  32 B per property (~0.75 GB on the 5.4M-node store), `Payload::Triple`
  72 → 56 B, and the relationship version stride follows (`RelVer`
  embeds `LiveRel` embeds `Payload`). Measured before/after figures
  ride the implementation change.
- Every `Value::Temporal(Temporal::…)` and `Value::Point(…)` nested
  pattern and every temporal/point construction site changes
  mechanically; no public API, wire protocol, or storage format
  changes.
- `Vector` becomes the pinning variant: a future `Value` shrink to
  16 B is one boxed variant away, and the new size pin names it.
