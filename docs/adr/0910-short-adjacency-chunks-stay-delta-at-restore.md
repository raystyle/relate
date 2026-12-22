---
type: adr
area: engine
claim: 1656838a7e7aebca58bdf09e1d14f06b26c14601
date: 2026-12-12
deciders: Relate maintainers
name: 0910-short-adjacency-chunks-stay-delta-at-restore
status: accepted
tags:
  - memory
  - storage
title: Short adjacency chunks stay delta at restore — the sealed chunk's fixed costs dominate below the gate
REFERENCES:
  - "[[adr/0551-sealed-delta-adjacency-store]]"
  - "[[adr/0599-adjacency-floor-arena]]"
  - "[[adr/0608-seal-restored-adjacency]]"
  - "[[adr/0655-churn-guarded-stability-seal-floor]]"
---

# ADR-0910: Short adjacency chunks stay delta at restore

## Context

A residency analysis of a 5.4M-node store (10.8 GB steady RSS) found the
adjacency tier at 1157 MB: 1076 MB of delta against 80 MB sealed, with only
6.1M of 18.8M hops sealed — 12.3M delta chunks averaging barely one hop, so
the per-chunk costs dominate, not the per-hop ones. The analysis proposed
sealing short chunks at restore (lowering `RESTORE_SEAL_HOPS` below 4), on
the model that the sealed form costs ~1.1 B/hop against the delta's 16
B/hop plus a 40 B chunk stride plus per-chunk vec allocation.

That model prices only the streams. Measured on the store, the sealed
tier's *per-chunk fixed costs* — the 12 B arena entry, its span-table
share, and the empty tombstone column every entry carries — are ~64 B per
chunk, and a restore-sealed run also retains its empty 40 B delta slot for
the type's iteration position. The delta side's chunk, census-priced with
its hop-vector reservation rounding, is ~87 B at one hop. Sealing a short
chunk therefore *adds* bytes: the stream's ~1.1 B/hop is an amortized
large-chunk figure; a 1–3-hop stream pays ~11–19 B of section fixed costs.

Measured directly (open of the store, gate lowered to seal every run):
census adjacency 1157 MB → 1791 MB (+634 MB: delta 1076 → 875 MB of
retained empty slots, sealed 80 → 916 MB), steady RSS 10786.8 → 10864.8 MB
(+78 MB), open 12.0 s → 11.6 s. The RSS move is far smaller than the
census move because the killed hop vectors were carrying ~45 B each of
allocator size-class rounding and bookkeeping — the delta tier's real
hidden cost, ~550 MB at this scale.

## Decision

**The restore gate stays at 4.** With the sealed chunk's fixed costs priced
in, the break-even
([ADR-0655](./0655-churn-guarded-stability-seal-floor.md)'s, corrected)
sits at 5–6 hops: sealing retires 16 B/hop against ~64 B of per-chunk
index plus the short stream's section fixed costs, the retained 40 B delta
slot cancelling. Below that, sealing is a measured regression, not a win.
No gate value helps a store whose chunks average one hop.

**The residency prize is real but lives in the fixed costs, not the gate.**
The measured path to it, in order: (a) hold tombstone columns in a side
map so a chunk with no tombstones — every chunk at a fresh restore — pays
no column stride; (b) drop the empty delta slot a restore-sealed run
retains, which needs the read paths to merge sealed-only types into the
first-seen iteration order — a read-shape change with its own contract
risk. Each is its own decision; neither rides a gate constant.

## Alternatives considered

- **Seal every run at restore (gate 1).** Measured above: +634 MB census,
  +78 MB RSS. Rejected.
- **A gate of 2 or 3.** Same fixed-cost arithmetic as gate 1 on a smaller
  population; the store's chunks average ~1.05 hops, so it captures
  nothing. Rejected.
- **Pool or inline the short delta hop vectors.** Attacks the same ~45
  B/chunk allocator overhead without touching the sealed tier's read
  shape; a plausible alternative to (a)+(b), likewise its own decision.

## Consequences

- [ADR-0655](./0655-churn-guarded-stability-seal-floor.md)'s break-even
  derivation is amended for the restore gate: the model must carry the
  sealed chunk's per-chunk index cost and the short stream's section fixed
  costs, not the large-chunk ~1.1 B/hop alone. Its stability floor and
  churn guard are untouched.
- The ~1 GB residency opportunity on low-degree stores stands, routed to
  the fixed-cost work named in the decision.
- A future proposal to lower the restore gate must show its per-chunk
  fixed costs on a low-degree store, not the amortized per-hop rate.
