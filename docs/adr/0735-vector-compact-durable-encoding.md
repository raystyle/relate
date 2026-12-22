---
type: adr
area: storage
claim: 7c757de9e763fcdff16835bf74851b4a20c72205
name: 0735-vector-compact-durable-encoding
status: accepted
tags:
  - perf
  - storage
  - values
title: A vector's durable form is its packed buffer — one family-tagged little-endian codec, base64 only as JSON transport
REFERENCES:
  - "[[adr/0127-store-version-compatibility]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0464-float16-vector-coordinate-gate]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0736-vector-stored-precision]]"
---

# 0735: A vector's durable form is its packed buffer

## Context

ADR-0706 packed a vector's coordinates in memory and left the durable form
unchanged: the WAL and the checkpoint's residual column write each
coordinate as its own tagged JSON number, 30-40 bytes per FLOAT32
coordinate, and open parses one JSON value per coordinate before packing
them again. An external contributor proposal measured the cost on a
10,000 x 384 FLOAT32 store: 67 MB on disk, 0.9-1.0 s to open, against
21 MB and 0.33 s with the packed buffer written as base64. A heap
measurement of the same shape confirms where open memory goes: about
17 MiB live after open (packing works) against a 306 MiB peak during open,
because the stored text costs about 19.5 bytes per coordinate and the
load path holds roughly four copies of it at once (file bytes,
decompressed page, string column, decoded text). The peak stays resident
as process memory after open. The measurements are the motivation; this
ADR fixes the design the proposal left open.

Two facts about the merged representation constrain any compact form:

- The `Int` family is legal under every float kind at full `i64` range
  (`VectorCoords::from_coords` packs any integer coordinate as `Int`). A
  width chosen by the vector's *kind* (f32 for FLOAT32) corrupts
  `[9007199254740993]` under FLOAT32. The width is a property of the
  *family* actually held.
- The checkpoint byte budget (`tagged_json_len`) measures the same
  `Serialize` output the writers emit. A compact form selected anywhere
  but in `Serialize` makes the budget drift from the bytes written.

## Decision

1. **One buffer codec, below base64.** `VectorCoords` gains an explicit
   little-endian, family-tagged byte codec — the one place a family's bytes
   are defined (`F32` 4 B, `F64` 8 B, `Int` 8 B `i64`). The tag space
   reserves the half-width families now (see 7). Base64 is the JSON
   spelling of those bytes and nothing more; Parquet residuals and any
   columnar store consume the raw bytes. The `Arc<[f32]>` is never
   reinterpreted as bytes (native endianness, alignment).
2. **The family tags the encoding, never the kind.** The durable object is
   `{"__type":"vector","coord":K,"dim":D,"fam":"f32"|"f64"|"i64"|"f16"|"bf16","b":B}`.
   The decoder rebuilds through the canonical constructor, which checks the
   family/kind pairing and exactness exactly as it does for every other
   decode.
3. **The element-list form stays decodable.** `"values"` is read as today,
   so every existing store, fixture and surface input decodes; one decoder
   reads both forms. A malformed `"b"` (not base64, a length that is not a
   whole number of coordinates for `fam`, a `dim` mismatch) is a loud decode
   error, never a fabricated value.
4. **The compact form is chosen unconditionally in `Serialize`.** The
   checkpoint byte budget and every writer see one choice. JSON, HTTP, Bolt
   and result-rendering surfaces keep the element-wise form: they render the
   value, they do not persist it.
5. **A derived companion is never serialized.** ADR-0424's sign bits, when
   built, are re-derived from the packed coordinates on decode (an `O(d)`
   pass inside the canonical constructor). The durable layout therefore
   changes once.
6. **Versioning is a plain bump.** The project is pre-publish: the WAL magic
   and the checkpoint manifest version advance together, readers of the old
   versions are kept only where a fixture needs them, and an older binary
   refuses a newer store before touching it. No segment rotation, no
   legacy-writable registry.
7. **Half-width tags are reserved now, enabled with the precision
   decision.** `f16` and `bf16` (2 B little-endian per coordinate, the
   IEEE binary16 and bfloat16 bit patterns) are defined in the codec's tag
   table in this change, so adopting a half-width stored family later
   needs no second format bump. One-byte FP8 tags (E4M3, E5M2) are
   reserved in the tag space and refused by decoders until a decision
   enables them. Whether any family is *written* by default is the
   stored-precision decision's call ([ADR-0736](./0736-vector-stored-precision.md)), not this codec's.

## Alternatives considered

- **Width by kind (the proposal as filed).** Rejected: lossy for the legal
  `Int`-under-float shape.
- **Compact form scoped to WAL and Parquet call sites.** Rejected: the byte
  budget must make the same choice, and two call-site lists are parallel
  state.
- **Raw bytes instead of base64 in JSON.** Not expressible in JSON; base64
  is the standard spelling and costs 4/3 of the buffer, still 7-9x smaller
  than the element-wise form.
- **Serialize the binary companion.** Rejected: a second format change and
  redundant bytes for a pass that costs less than the parse it follows.

## Consequences

- On-disk vector bytes drop from 30-40 B to 4 B x 4/3 per FLOAT32
  coordinate; open stops parsing a JSON value per coordinate.
- The first open of an old store re-encodes through the migrate-on-open
  checkpoint; no data changes value.
- Every durable reader and writer of a vector routes through the one
  codec; adding a family later is one tag and one width row.

## Verification

- Round trip of every family and kind (the reserved half-width tags
  included, exact bit patterns) through WAL and checkpoint, including
  `i64::MAX` and `2^53 + 1` under FLOAT32 (pinned already for the element
  form).
- Both forms decode to equal values; malformed `"b"` payloads fail loudly.
- `tagged_json_len` equals the encoded byte length for a vector.
- Golden store written by the current main, opened and migrated.
- Open-time, size and peak-memory A/B on the 10,000 x 384 FLOAT32 store;
  the peak during open falls with the stored bytes, and live heap is
  reported beside process memory.

## Later references

- [ADR-0818](./0818-promoted-vector-parquet-columns.md) promotes uniform
  vector property keys to typed `FixedSizeList` columns in wide Parquet
  checkpoints (manifest versions 9/10); the packed base64 form defined here
  remains the WAL, JSON snapshot, and Parquet residual encoding.
