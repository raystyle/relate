---
type: adr
area: engine
claim: b63637788aa31b322c3304f2af7ecdb81d808c80
date: 2026-12-22
deciders: Relate maintainers
name: 1008-a-follower-never-shows-a-frame-the-writer-has-not-synced
status: proposed
tags:
  - wal
  - follow
title: A follower never shows a frame the writer has not synced
REFERENCES:
  - "[[adr/0137-wal-follow]]"
  - "[[adr/0441-follower-gap-yield]]"
---

# ADR-1008: A follower never shows a frame the writer has not synced

## Context

[ADR-0137](./0137-wal-follow.md) lets a follower apply any complete frame in
the active segment, including one the writer has not synced, and rejects a
durable-LSN barrier because it adds a cost on the writer. It repairs the
divergence afterwards: when a crash trim shortens the segment under the
follower's cursor, the follower sees a gap and reloads.

A model of the two-process handoff (a follower, a writer, the writer lease,
a crash that drops unsynced pages) shows what that repair cannot give:

- **A follower's view goes backwards.** It shows a frame, a crash trims the
  frame away, and the reload shows a state without it. A reader that
  observed a row can later observe that the row never existed.
- **Detection is not complete.** A gap is recognised from the segment's
  length and the next record's sequence number, never from content. A
  follower that is slow enough to miss the trim, while the restarted writer
  regrows the segment past the follower's cursor, sees no gap. It keeps a
  frame that is not in the log, and a later promote makes that graph the
  writer's graph.

Both are a consequence of showing data the writer may still lose, not of
the reload.

## Decision

1. **A follower applies only through the writer's durable position.** A
   frame is visible to a follower once the writer has made it durable, and
   not before. The writer publishes the durable position, advanced after
   each sync, in a form a read-only handle can read without writing.
2. **A follower's view never goes backwards.** Reload remains for a
   checkpoint gap, where the follower moves forward to a state that includes
   everything it showed.
3. **A promoted writer holds only what the log holds.** Promotion takes the
   lease, applies the remaining tail, and syncs it before the first write
   is admitted. A follower never carries a frame past the durable position
   into the writer role.
4. The follower makes no durability promise to its own readers beyond this:
   what it shows survives a crash of the writer.

[ADR-0137](./0137-wal-follow.md) item 4 and its rejected alternative
"Publish a durable LSN before a frame may be applied" are reversed by this
decision.

## Cost

- **Staleness.** A follower lags the writer by the time between syncs. With
  a sync on every commit the added lag is one sync; with a periodic sync
  (every second) it grows to as much as that interval. A reader that needs
  the newest frame reads from the writer.
- **A small write on the writer's sync path**: one position update per
  sync, not per commit.

## Alternatives considered

- **Keep applying to the tip and repair by reload** (the current rule).
  Rejected: it cannot hold monotonic reads and cannot detect every
  divergence.
- **Detect divergence by content** (checksum the frame at the cursor).
  Rejected as the only defence: it makes a follower correct only after it
  noticed, and it still shows a frame that is later lost.
- **Make every commit visible only after its sync, in the writer.**
  Rejected: it changes the writer's group commit to protect readers who may
  not exist.
- **State no promise.** Rejected: a follower is used as a read replica, and
  a view that can withdraw what it showed is not usable as one.

## Consequences

- The follower's apply loop is bounded by the published durable position;
  a missing or unreadable position is a follower that does not advance, not
  one that applies to the tip.
- Promotion syncs the adopted tail before it admits a write.
- The handoff model holds monotonic reads and "a promoted writer's graph is
  a subset of the durable log" as required invariants; both hold for this
  design.
- The follow documentation states the lag bound.
