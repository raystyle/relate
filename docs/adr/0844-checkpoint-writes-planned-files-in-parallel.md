---
type: adr
area: engine
claim: 8b1446623d260bd0ed5897675da0800a4514ea2a
date: 2026-12-09
name: 0844-checkpoint-writes-planned-files-in-parallel
status: accepted
tags:
  - checkpoint
  - import
title: The checkpoint writes its planned shard files on a bounded worker pool
REFERENCES:
  - "[[adr/0022-id-window-checkpoint-shards]]"
  - "[[adr/0183-coalesce-checkpoint-shards]]"
  - "[[adr/0553-wide-columns-are-the-parquet-checkpoint-format]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0724-bulk-import-command]]"
  - "[[adr/0802-graph-export-promoted-column-stats]]"
---

# ADR-0844: The checkpoint writes its planned shard files on a bounded worker pool

## Context

A checkpoint rewrites id ranges as units
([ADR-0183](./0183-coalesce-checkpoint-shards.md)). Planning walks the live
rows once, measures them, and cuts each unit into files; writing then
visits the planned files one after another, each decoding its rows from the
graph, encoding them into a Parquet shard, fsyncing it and preflighting it.
The files are independent by construction: they cover disjoint id ranges,
carry random names, and become visible only when the manifest names them.
Nothing in the format orders their writing.

The checkpoint is shared code: every checkpoint of a native store goes
through it, a bulk import ([ADR-0724](./0724-bulk-import-command.md)) being
the extreme case. On a Stack Overflow subset (5.4M nodes, 9.4M relationships, 19 shard
files, release build, one machine) the checkpoint writer takes about 13 s of
a 19 s import, on one core while the others idle. The same holds for any
large checkpoint, where the files of a rewrite are written serially.

Two obstacles keep the writer single-threaded. The writer reads the graph
through `&dyn GraphExport`, which does not promise `Sync`; and the writer's
bookkeeping of the paths it created (`owned`, used to remove a failed
checkpoint's files) is one `&mut Vec`.

## Decision

1. **A planned file is the unit of parallel work.** Planning stays
   sequential and unchanged: it already produces, per rewrite unit, the
   list of files that tile it. Writing hands each planned file to a worker.
   A file's own halving on an envelope miss
   ([ADR-0553](./0553-wide-columns-are-the-parquet-checkpoint-format.md))
   stays inside its task. Cut policy, window width and byte targets do not
   change; a checkpoint plans the same files it plans today.

2. **`GraphExport` requires `Sync`.** Every implementation in the workspace
   already is; the bound makes the guarantee the writer relies on explicit
   instead of a per-caller promise. A graph that serves reads through
   interior state keeps that state behind its own synchronization, and
   keeps it per reader where one shared cache would serialize the pool: the
   importer's spill reader holds a read-ahead window per reading thread
   (one shared window evicted on every read and made the pool slower than
   one thread).

3. **A bounded pool.** The writer uses at most
   `min(available parallelism, 8)` workers. Peak in-flight memory is bounded
   by workers times one file's decoded and encoded budget, which planning
   already caps at the byte target, so the checkpoint's memory ceiling
   scales by a documented constant, not with the data. The pool is the
   `std::thread::scope` the storage crate already uses; no new dependency.
   A single planned file, one available core, or a target without threads
   (wasm) writes inline, the path every checkpoint took before this decision.

4. **Deterministic output order.** Workers return their parts; the writer
   collects them in plan order, so the manifest lists parts in id order as
   it does today. File names stay random, so two checkpoints of the same
   graph are semantically equal (same rows, same schema, same ranges) but
   not byte-identical, as they are not today.

5. **Per-task state.** A task owns its copy cursor and its list of created
   paths; the lists merge into the checkpoint's `owned` list in plan order
   when the tasks join. A unit's carried-column analysis, read from the kept
   parts' footers, is computed once per unit and shared immutably.

6. **Failure.** The first error stops handing out new files; running tasks
   finish or fail; every candidate any task created is removed through the
   existing discard path, and the error returned is that of the earliest file
   in plan order, so a failing checkpoint reports the same error whatever
   the schedule. The manifest is published only after every task has joined,
   exactly as now, so a crash or an error leaves the previous generation
   intact.

7. **Out of scope.** Parallelizing column encoding inside one file, the
   planning walk, and the importer's parse and commit stages are separate
   decisions with their own measurements.

## Consequences

- A large checkpoint and every bulk import use the machine's cores for the
  write phase. The expected gain is bounded by the number of planned files
  and by disk bandwidth; a checkpoint of one file gains nothing.
- Peak memory during a checkpoint rises by up to `workers - 1` file budgets.
  The memory-shape and checkpoint baselines run before and after, in the
  baseline environment's 2 vCPU class, where the pool is two wide.
- Tests: a checkpoint written with one worker and with many reads back to
  the same graph and the same manifest ranges; a fault injected in the
  middle file leaves no candidate behind and returns the earliest file's
  error; the planned-file list is identical for either width.
- Rejected: parallelizing per previous part (units that copy clean rows share
  a cursor and rarely number more than a handful); a work-stealing runtime
  (a new heavy dependency for a loop of tens of tasks); making the worker
  count a user flag before measurements justify one.

## Acceptance

Measured before merge: the Stack Overflow subset and the full dataset
through `relate import`, and `make fraud-checkpoint` in the baseline
environment, each before and after, user and wall time and peak RSS.
