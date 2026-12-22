---
type: adr
area: infra
claim: 50e51838eb1c079a33c4e260983b76c274c46c69
date: 2026-12-21
deciders: Relate maintainers
name: 0985-crash-model-power-cut-epochs
status: accepted
tags:
  - testing
  - storage
  - wal
title: The crash model continues after a power cut, and a defect it first finds enters the expected list only through its own ticket
REFERENCES:
  - "[[adr/0964-named-verification-invariants]]"
  - "[[adr/0966-crash-persistence-model]]"
---

# 0985: The crash model continues after a power cut, and a defect it first finds enters the expected list only through its own ticket

## Context

The bounded-exhaustive crash model ([ADR-0966](./0966-crash-persistence-model.md))
crashes only inside the last step of a sequence. After a crash the store is
never written to again, so "crash, recover, keep writing, crash again" is
unexercised: a frame the first crash lost could reappear after later writes
reuse its LSN, a manifest could be judged against commits that no longer
exist, and a recovery that leaves a segment behind could break the next
checkpoint. The sequence also has no way to say which of its earlier steps can
still explain a defect once a power cut has intervened.

The model also carries a list of known defects (`EXPECTED_FAILURES`) that may
only shrink. A longer reach will find defects the list does not know, and the
rule for admitting one was unwritten: a gate must not be made to pass by
listing a finding.

## Decision

1. **A power cut is a step.** `PowerCut` takes the pessimistic power-loss
   image of the trace so far (nothing unsynced survives, a file sync persists
   its own entry), opens the store over that image on a fresh trace seeded
   as durable, and continues the sequence there. The fresh trace is a new
   *epoch*. No second crash mechanism exists: the cut is the existing image
   builder, and the seeded trace is the existing way a recovery open is
   traced. A kill between steps is already `Restart` (the WAL has no `Drop`).
2. **The model is rebased at the cut.** The commits kept are those the image
   recovers to, read from the model's own record of frame bytes (never the
   scanner). They count as barriered from the start of the new epoch, the
   live-restart record is cleared, and manifests stay (they match by bytes).
   Property values of commits appended in epoch *n* carry *n*, so a frame of
   an earlier epoch that resurfaces at a reused LSN replays to a different
   state and is a state mismatch.
3. **A defect is explained by the steps of its own epoch.** The explainer
   sees the steps since the last cut only: a relaxed rotation before a cut
   cannot excuse a hole after it.
4. **The run stops where the model cannot judge it, and the sweep counts
   each stop by reason.** A cut image with an unexplained manifest or that
   does not open is a finding of the shorter sequence. A cut image the engine
   recovers to other than the model's prefix is only the relaxed rotation's
   hole (the engine keeps the frames above it); the driver refuses any other
   sequence. And a checkpoint whose pin is below the store's LSN (a recovery that leaves a
   closed segment of checkpointed commits) publishes the live graph under a
   lower label than the model's dump; the oracle has no data-LSN notion, so
   the run ends there. Both are recorded, not hidden: the second is a stated
   gap of this tier.
5. **Bounds.** The cut alphabet is the one-epoch alphabet plus `PowerCut`, and
   runs as its own test at the same depth `N` as the one-epoch sweep (4 per
   pull request, 5 nightly). Beyond 5 the one-epoch sweep itself reports
   findings the list does not hold; that depth is not supported.
6. **How a defect first found by a model extension is admitted.** It gets its
   own ticket (High, engine, correctness). It may enter `EXPECTED_FAILURES`
   only with that ticket and a strict signature matching that defect alone:
   the kinds it carries, the steps that enable it, never a class-wide
   pattern. A durability defect is reported to the owner the same day. The
   list may only shrink, except by this route; no entry is added to make a
   change pass.
7. **Registry.** The INV-DUR-1 and INV-DUR-2 *Home* is the crash model
   (`relate/relate-storage/tests/recovery_crash_exhaustive`) plus a protocol
   specification to be named; the wal-model-extension target of
   [ADR-0964](./0964-named-verification-invariants.md) decision 6 is
   replaced accordingly.

## Alternatives considered

- **Crash at every step boundary of a longer trace in one sweep.** The
  alphabet is one step wider and the length bound is the cost driver; a
  cut-free sweep stays the cheap default and the cut tier is its own test.
- **Seed the cut image under both persistence policies.** The second policy
  loses new directory entries and doubles the tier; the one-epoch sweep
  already covers it at every crash point.
- **Resume the same trace after a kill (a `revive` on the crash VFS).**
  Needed only for a crash inside a step that then continues; left for a
  sampled tier.

## Consequences

- Sequences that cut and keep writing are checked against INV-DUR-1, -2 (the
  recovery open's own crash points stay in the one-epoch sweep) and -3 at
  every crash point of the last step; at N=4 the tier runs in about 4 s.
- The tier is silent about checkpoints that follow a recovery with a stale
  pin (decision 4); closing that gap needs the oracle to distinguish the
  label of a manifest from the LSN of the data it holds.
- Later work (a sampled tier over longer traces, a protocol specification)
  extends the alphabet or the oracle through a new ADR.

## Later references

- `SAMPLED_FAILURES` is the sampled tier's list under the same admission
  rule as `EXPECTED_FAILURES` (ticket, strict signature, shrink-only
  witness): a kill is not a step, so a defect only the sampled tier reaches
  cannot be a step sequence.
