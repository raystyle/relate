---
type: adr
area: engine
claim: b66afcc308f41d3671d467245f9171a2bce7545b
date: 2026-12-10
name: 0864-checkpoint-promotion-from-global-key-counts
status: accepted
tags:
  - checkpoint
  - parquet
title: Checkpoint column promotion reads global per-key counts, with hysteresis and a derived cap
REFERENCES:
  - "[[adr/0534-wide-column-parquet-shards]]"
  - "[[adr/0553-wide-columns-are-the-parquet-checkpoint-format]]"
  - "[[adr/0802-graph-export-promoted-column-stats]]"
  - "[[adr/0844-checkpoint-writes-planned-files-in-parallel]]"
---

# ADR-0864: Checkpoint column promotion reads global per-key counts, with hysteresis and a derived cap

## Context

A wide part promotes a property key to its own Parquet column when at least
half of the part's rows carry it with one flat type
([ADR-0534](./0534-wide-column-parquet-shards.md),
[ADR-0553](./0553-wide-columns-are-the-parquet-checkpoint-format.md)). The
writer learns this by decoding every row of the part once before it writes
(`derive_columns`). [ADR-0802](./0802-graph-export-promoted-column-stats.md)
let a graph hand the writer those counts so the pass is skipped, but only the
bulk importer implements it: every engine checkpoint still walks every row. On
the property-light `pokec:medium` fixture the walk is about 370 ms of CPU,
about 180 ms of it on the critical path of a roughly 485 ms checkpoint, and it
is the main reason the Parquet checkpoint trails the other codecs.

Three further facts shape the decision:

- The per-part rule flips at the boundary: a key at 49% in one part and 51% in
  the next is a column in one file and residual in the other, so a store's
  schema churns with whichever id range a checkpoint happens to rewrite.
- The column cap is a constant 32 per part, which stands in for two real
  limits, the page budget of a file ([ADR-0844](./0844-checkpoint-writes-planned-files-in-parallel.md)
  writes its planned files in parallel, and a file holds at most
  `MAX_PAGES / (2 × leaves) × 1024` rows) and the cost of a wide row. A part
  holds the rows of every label in its id range, so a store with several labels
  competes for those 32 columns.
- A promoted column that is mostly null costs almost nothing in Parquet (a
  run-length-encoded definition stream), and a key that is promoted but sparse
  is still stored correctly. A loose promotion decision therefore costs a
  little space or speed; it never loses a value.

## Decision

1. **Global counts per entity kind.** The engine graph keeps, for nodes and for
   relationships separately, the row count and, per property key, how many
   rows carry a non-null value of each value shape: the four scalar column
   shapes, a vector per element family and dimension, and one residual shape
   for every value with no column shape. The counters are exact and
   label-less. They are separate from the planner's per-key statistics, which
   are lazy, sketched, budgeted and node-only. One classifier, in the engine
   API, serves the counters and the writer's walk.
2. **Maintained where properties change.** The counters are updated at every
   site that installs, changes or removes a property value or a row: create,
   set, remove, delete, store load and WAL replay. Load installs every row into
   the graph, so the counters are rebuilt on open with no extra scan and are
   never persisted.
3. **Transactional.** The counters move only where a commit's ops are applied
   to the graph: a transaction's writes live in a private overlay until
   commit, so a rolled-back or conflicting transaction never reaches them.
   They count the visible committed row of each id, never a superseded
   version or an uncommitted write. A write window that fails after its first
   op is undone by the abort, which recounts from the rows it left. The
   checkpoint cut copies the counter set with the rest of its image, under
   the publication boundary that fixes which commits the cut includes, so the
   writer sees counts that match the rows it encodes while later commits
   proceed (one small counter per key and kind: the copy is O(keys)). Replay
   applies each recovered commit through the same sites a live commit does.
4. **The writer reads them.** A new defaulted `GraphExport` method returns the
   global counts of a kind. When a graph answers, every part of that kind takes
   its promoted columns from them and no row is decoded for the schema. A graph
   that does not answer derives the same global counts by one walk over the
   kind's rows, so the stored schema never depends on which route ran.
5. **Hysteresis.** A key is promoted when `non_null / rows >= T_up`. A key
   already promoted by the store's previous parts (the union of their column
   sets, which the manifest already carries) stays promoted while
   `non_null / rows >= T_down`, with `T_down < T_up`. A key promoted in no
   previous part needs `T_up`; a fresh store or an import uses `T_up` alone. No
   new persisted state: the previous decision is read from the previous parts'
   schemas. The starting values are `T_up` = one half (today's share) and
   `T_down` = one quarter; a measurement-led retune of either is a later
   change, and `promotes` stays the one spelling of the rule.
6. **Shape state is exact.** A key whose rows carry more than one shape, or a
   value with no column shape, is mixed and stays residual. Because the
   counters hold a count per shape, removing the last odd value makes the
   key flat again, exactly as a walk over the remaining rows would find it:
   the counters and the walk never disagree, which keeps the stored schema
   independent of the route.
7. **The column cap is derived, not fixed.** For a kind the cap is
   `min(ceiling, floor(page_ceiling / (2 × groups)) - leaf_columns)`, where
   `groups` is the smaller of the kind's row groups and the row groups of the
   smallest file worth writing (`FILE_ROWS_FLOOR`). A small store, which fits
   one file, may promote far more keys than a large one. The proposed starting
   values are a floor of 250,000 rows (about 130 columns at that size) and an
   absolute ceiling of 512 columns, to be set by measurement of footer size,
   decode budget and row width. A part's row bound is planned from its actual
   promoted-column count with the same formula, so a part that promotes few
   columns keeps its large files. When more keys pass than the cap allows, the
   keys with the highest presence ratio win, ties broken by key order, so the
   schema stays deterministic. Keys already carried by a previous part always
   keep their column: the cap limits new promotions, so a store that grows
   never drops a column because its cap shrank.

## Consequences

- The schema pass leaves every engine checkpoint's critical path. The target,
  to be measured, is the `pokec:medium` checkpoint at or below the rkyv codec's
  time on the same machine.
- A store's column set no longer depends on which id range a part covers, and
  does not flip at the boundary.
- Stored bytes change against the per-part rule: a part can carry an all-null
  column for a key it lacks, and a key that is dense in one part but globally
  rare stays residual, which reads slower. Every read stays correct and no
  value is lost. Readers take each part's columns from its own schema, so the
  change needs no format-version bump.
- Memory is one small counter set per key and kind, independent of row count.
- The importer's per-window accumulators
  ([ADR-0802](./0802-graph-export-promoted-column-stats.md)) are summed to the
  same global counts; their equality test against the walk becomes a test
  against the global rule.
- A counter that drifts from a row walk is a defect. Verification, in the
  change that adds the counters: a test compares the counters with a walk
  over the same rows after mixed workloads (create, set, remove, delete,
  replay, reload, an aborted write window, an id loaded twice); a rolled-back
  or conflicting transaction leaves them unchanged; the cut's frozen counts
  equal a walk over the rows the cut serves while later commits land. In the
  change that makes the writer read them: a measurement writes the same part
  with 0, 8, 32 and 128 all-null promoted columns and records bytes and
  write time, to confirm that a null column is close to free, and the
  checkpoint time of the `pokec:medium` fixture is compared with the rkyv
  codec's.

## Alternatives considered

- **Keep the per-part walk and make it cheaper** (read property statistics
  without materializing each row, or derive in parallel). Lower risk, but the
  pass remains and the boundary flip is untouched.
- **Per-id-window counters** (the importer's design extended into the engine).
  Keeps the per-part rule and its bytes, but the counters are keyed by id
  bucket and must follow id reuse, and the boundary flip stays.
- **Per-label counters.** The decision unit is the part, an id range, which can
  mix labels; a label ratio then needs a rule for mixed parts.
- **Reuse the planner's per-key statistics.** They are lazy, sketched, evicted
  under a budget and node-only; the writer needs exact counts for every key of
  both kinds.
- **Persist the counters with the manifest.** Opens stay cheap, but it adds a
  format change; rebuilding at load costs nothing extra because load already
  installs every row.
- **Partition parts by label.** Makes the column cap per label and removes the
  mixed-part problem, but changes the part layout and pruning; a separate
  direction recorded by [ADR-0534](./0534-wide-column-parquet-shards.md).

## Later references

- Decision 5 reads the previous decision "from the previous parts' schemas
  (the manifest already carries them)". The manifest records a part's id
  range, rows and bytes, not its columns, and an incremental checkpoint reads
  no clean shard (ADR-0183). The writer therefore unions the column sets of
  the footers a checkpoint already reads (the kept parts of the units it
  rewrites) and, for a coalescing checkpoint, which reads clean shards anyway,
  those of a bounded sample of the kind's previous parts (the first, the
  middle and the last by id). Parts written under a kind-level decision share
  their columns, so this stands for the store. A key those footers promote
  with two types counts as not promoted. The columns a unit copies rows from
  stay mandatory carried columns, as before.
- The column cap stays [`MAX_PROMOTED_COLUMNS`] (32) in the change that makes
  the writer read the counters; the derived cap (Decision 7) is a separate
  change, since it moves the file planner's row bound and the reader's
  ceiling.
- The derived cap (Decision 7) is implemented as `Kind::column_cap`: the
  number of columns that keeps a file of the smaller of the kind's rows and
  250,000 rows (244 row groups) within the page envelope, between the old 32
  and 512 — about 131 columns for nodes and 129 for relationships at and
  past the floor, 512 for a kind under about 63,000 rows. The file planner
  sizes a file's row bound from the columns the checkpoint decided
  (`Kind::page_envelope_rows(columns)`, also clamped to the reader's row
  bound), and the reader accepts a part of up to 512 promoted columns; a part
  of 33 to 512 columns is refused by a binary that still holds the old bound
  of 32. A carried column past the cap stays (the cap limits new promotions).
- The null-column measurement the ADR asked for does not confirm that a null
  column is close to free. The same 100,000-node part (three real columns)
  written with 0, 8, 32 and 128 extra promoted columns no row carries is
  2,168,695, 2,262,356 (1.04x), 2,543,615 (1.17x) and 3,670,822 (1.69x) bytes,
  and takes 38.9, 49.8, 78.9 and 201.4 ms to write: about 12 KB and 1.3 ms
  per null column per 100,000 rows, the per-row-group page headers and
  statistics of an all-null column chunk. A key promoted at half or a quarter
  of the kind's rows is rarely all-null in a file, so the cost lands where a
  key is skewed across id ranges (a file whose range lacks it); the rule
  bounds the number of such columns by the cap, not their cost.

