---
type: adr
area: engine
claim: 2cdadb85719004e2cc7801e826d3a02eecfdad52
date: 2026-12-10
deciders: the maintainers
name: 0884-read-only-open-admits-a-store-with-no-wal-segment
status: accepted
tags:
  - storage
  - wal
title: A read-only open admits a checkpointed store whose WAL holds no segment
REFERENCES:
  - "[[adr/0136-read-only-open]]"
  - "[[adr/0137-wal-follow]]"
  - "[[adr/0480-one-access-flag-read-only-freshness]]"
---

# ADR-0884: A read-only open admits a checkpointed store whose WAL holds no segment

## Context

[ADR-0136](./0136-read-only-open.md) §2 says a read-only open does not
create or repair, and read it strictly: a WAL directory with no segment
fails the open ("read-only open requires an existing WAL").

A store with a complete checkpoint ends its life with one empty trailing
segment, a header and no frames. That file carries no data, and it is the
first thing a copy, a restore or an archive tool drops. The writable open
recreates it silently, so the same directory opens for a writer and is
refused to a reader. The refusal protects nothing: with the checkpoint
complete and no segment past it, there is no frame to replay.

## Decision

1. **A missing segment is an empty log, not a missing WAL.** When the
   store has a published checkpoint, a read-only open whose WAL directory
   holds no segment opens at the checkpoint with nothing to replay. It
   creates no file, directory or lease. The log is expected to hold a
   segment only once something writes.
2. **A store with neither is still not a store.** A WAL with no segment
   and no published checkpoint fails the open as before: there is no
   history to read. A missing store or identity marker keeps its
   existing error, and a native store whose WAL directory is gone fails
   the lease check before any segment is listed. A caller-supplied VFS
   lists a missing directory as empty, so there the two are one case and
   both are admitted.
3. **A writer recreates the segment.** The writable open already creates
   the first segment; nothing changes there. A follower of the read-only
   handle sees the empty log as idle at the checkpoint and picks up the
   first segment the writer creates, through the same follow path as any
   other new segment.
4. **Segments that exist keep every existing check.** A torn tail, a short
   highest segment, a gap or a segment past the checkpoint is judged
   exactly as before. Only the total absence of segments is admitted.

## Consequences

- A copied or restored store opens read-only without a prior writable
  open. The recovery step the old error implied ("open it once
  writable") is no longer needed.
- A WAL lost entirely after a checkpoint reads as the checkpointed state.
  The writable open has always treated it the same way, so this adds no
  new blind spot; durability of the frames after the checkpoint is a
  property of the writer, not of the reader.
- The pinned fail-closed test for a store with a checkpoint changes to
  expect success; the same test with no checkpoint still expects failure.

## Later references

Narrows §2 of [ADR-0136](./0136-read-only-open.md): "does not create or
repair" stands; "requires an existing WAL" now means a checkpoint or a
segment.
