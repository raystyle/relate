---
type: adr
area: engine
claim: b4dd4eb028cdcb9c23340b8677a483bac928f0e9
date: 2026-12-07
name: 0802-graph-export-promoted-column-stats
status: accepted
tags:
  - checkpoint
  - import
title: A graph may hand the checkpoint writer its promoted-column statistics
REFERENCES:
  - "[[adr/0553-wide-columns-are-the-parquet-checkpoint-format]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0724-bulk-import-command]]"
---

# ADR-0802: A graph may hand the checkpoint writer its promoted-column statistics

## Context

The Parquet checkpoint writer fixes a shard file's schema before it opens
the file ([ADR-0553](./0553-wide-columns-are-the-parquet-checkpoint-format.md)):
a key is promoted to its own column when at least half of the file's rows
carry it with one flat type. The writer learns this by decoding every row of
the file once to count keys and types (`derive_columns`), then decoding every
row a second time to encode it (`encode_wide_rows`). The schema pass reads
the whole file's rows before the first byte is written, so it cannot be
folded into the encode pass.

`relate import` ([ADR-0724](./0724-bulk-import-command.md)) already holds
that information. It assigns dense node and relationship ids in input order
and sees every property value once, as a typed value, while it spills the
row. Measured on a Stack Overflow subset (5.4M nodes, 9.4M relationships,
19 shard files, release build, one machine): the checkpoint writer takes
about 13 s of a 19 s import; of that, the schema pass is 4.1 s, the encode
pass 8.6 s, and fsync plus preflight 0.4 s. The schema pass is a repeat of
work the importer has already done.

## Decision

`GraphExport` gains one optional method:

```rust
fn promoted_column_stats(&self, kind: EntityKind, ids: Range<i64>)
    -> Option<PromotedStats>;
```

defaulting to `None`. `PromotedStats` carries, per key, the count of rows
with a non-null value and the key's type state (none seen, one flat type, or
mixed), plus the row count: exactly the inputs `derive_columns` reduces to a
schema. When a graph answers `Some` for a file's id window and the file
encodes every row of that window (no copied clean rows from a kept part), the
writer derives the columns from the statistics through the same `promotes`
rule and skips the decode pass. Any other case runs the existing pass
unchanged.

The rule that keeps this safe: **a hint must equal what the decode pass would
derive.** The storage crate tests that both routes share one reduction, and the
importer's tests compare its statistics with a row walk over the same
ranges; the measured import store is byte-identical with and without the
hint. A graph that cannot guarantee
equality returns `None`.

`ImportGraph` answers from per-bucket accumulators (1,024 ids per bucket) the
importer updates as it assigns ids, and only for a range whose ends fall on
bucket boundaries or past the last row; a file cut elsewhere takes the row
walk, so the cost is one counter update per non-null property at
spill time, off the checkpoint path. The live engine graph does not
implement the method; its checkpoint path, memory shape and results do not
change.

## Consequences

- The schema pass leaves the import's critical path: about 4 s of 19 s on the
  measured data, with an identical store.
- `GraphExport` grows a defaulted method; the one engine implementation and
  every codec are untouched.
- The importer carries per-window, per-key counters: memory proportional to
  distinct keys times windows, not to rows.
- The equality rule couples two reductions (importer accumulator and
  `derive_columns`); both reduce through the shared `promotes` and
  `ColumnType::of_value` so one definition of "promotable" exists.

## Alternatives

- **Cache decoded rows between the passes.** A file holds up to 786k rows;
  retaining their maps costs hundreds of MB and breaks bounded memory
  ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).
- **Sample rows for the schema.** Changes which keys promote and so the
  stored bytes; the equality rule would be lost.
- **Merge both passes into one streamed pass.** The schema must precede the
  writer and the writer must precede the rows, so one pass would hold the
  file's rows in memory, the cache alternative again.

## Later references

- [ADR-0864](./0864-checkpoint-promotion-from-global-key-counts.md) replaces
  the per-range `promoted_column_stats` hook with the kind's global property
  counts (`GraphExport::global_property_counts`): the writer decides a kind's
  promoted columns once from them, and the importer sums its counts into the
  same answer. The hook, its `PromotedStats` types and the importer's
  per-bucket accumulators are gone.
