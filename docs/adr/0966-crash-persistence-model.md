---
type: adr
area: infra
claim: f3973f4ae7a84516859a47eb5d63cf82647fc6dd
date: 2026-12-20
deciders: Relate maintainers
name: 0966-crash-persistence-model
status: accepted
tags:
  - testing
  - storage
  - wal
title: A recorded-trace crash VFS defines which crash states the durability tests must survive
REFERENCES:
  - "[[adr/0020-segmented-wal-concurrent-checkpoint]]"
  - "[[adr/0077-embedded-durability-boundary]]"
  - "[[adr/0089-immutable-checkpoint-shard-publication]]"
  - "[[adr/0103-engine-surfaces-testing-layout]]"
---

# 0966: A recorded-trace crash VFS defines which crash states the durability tests must survive

## Context

The durability contract ([ADR-0077](./0077-embedded-durability-boundary.md))
says what an acknowledged commit survives in each write mode, and
checkpoint publication ([ADR-0020](./0020-segmented-wal-concurrent-checkpoint.md),
[ADR-0089](./0089-immutable-checkpoint-shard-publication.md)) orders the
manifest, the directory sync and the WAL recycle. No test in the tree
loses un-synced bytes. The WAL property suites cut the log at commit
boundaries or tear one tail; the fault-injecting VFS wrappers fail calls but
keep every write; the only fsync-loss tool runs outside the test suite and
only on demand. A crash between two VFS calls of a checkpoint, or inside
recovery, is therefore never exercised, and "which crash states count" is
nowhere written down.

## Decision

1. **A crash VFS in the test-support crate.** `CrashVfs`, behind the cargo
   feature `crash_vfs`, forwards to a real VFS and records every mutating
   call, with the written bytes, as a trace. It is a development
   dependency only ([ADR-0103](./0103-engine-surfaces-testing-layout.md)
   R2); no normal dependency enables the feature.
2. **Crash images are a pure function of the trace.** A crash falls after
   the first n events. The image is built from the trace, a persistence
   kind and a policy, and is materialized on the Memory VFS or on a temp
   directory of the Native VFS. The same image can seed a second trace, so
   a crash inside recovery is testable.
3. **The reachable crash states are exactly these.** `Kill`: every call
   made so far persists. `PowerLoss`: a write persists only if a later
   file sync of the same file precedes the crash, and a create, rename or
   remove persists only if a later sync of its parent directory does (a
   file sync also persists a new entry when the policy says the file system
   orders that). `PowerLossTorn`: as `PowerLoss`, with one un-synced
   write cut at a byte offset. `DirOrder`: as `PowerLoss`, with any bounded
   subset of the pending directory operations persisted, in trace order.
   `ZeroFill`: a tail extended but not written reads back as zeros
   (opt-in). An unsynced rename may or may not have happened, and the
   enumeration yields both outcomes. A same-directory rename is durable once
   that directory is synced after it; a cross-directory rename only once
   both its source and its target directory are. A durable entry operation
   supersedes the earlier pending ones on the same file. The default model is
   pessimistic; a journaling profile, where either parent's sync suffices,
   is an explicit opt-in. Nothing else is modelled: directories are not renamed, reordered
   writes within one sync window are not enumerated, and a handle is
   attributed to the file now at its path.
4. **These states are the trusted base of the durability invariants.** The
   default assumes POSIX gives no ordering guarantee beyond a completed sync
   of the file or the directory. A check that claims to cover recovery or
   checkpoint publication states which of the kinds above it enumerates and
   up to what bound, and whether it opts into the journaling profile. Real
   hardware power loss, silent corruption and file systems weaker than
   the model stay outside it.
5. **The tests run in the pull-request lane.** Crash tests that enumerate
   under a stated bound join the ordinary test lanes of their crate, sized
   to fit the lane's time budget; deeper bounds run in the scheduled
   property-test workflow. A crash test that confirms a defect is
   recorded in an explicit expected-failure list that names its tracking
   record, and the list may only shrink.

## Alternatives considered

- **Rely on the on-demand power-loss runs.** Rejected: they sample whole
  database runs, take hours and cannot place a crash between two named
  calls.
- **Enumerate crashes inside each VFS implementation.** Rejected: it would
  couple the model to one VFS and give the Native and Memory VFS different
  crash semantics.
- **Replay the WAL scanner to compute the expected state.** Rejected: the
  oracle would share the scanner's defects. The expected state comes from
  the model's own record of surviving commit frames.

## Consequences

- The crash states a durability check must survive are a written list, and
  a gap is a state missing from it, not an unstated assumption.
- The model is a test-only dependency; no engine code changes.
- Confirmed defects are filed and tracked, not fixed in the model change.
- The list in decision 3 is a model, not a measurement of any one file
  system; narrowing or widening it is a new decision.
