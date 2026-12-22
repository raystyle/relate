---
type: adr
area: engine
claim: 1a73ac99064f16ab078d0252a0e33b50b0d4e290
date: 2026-12-17
deciders: Relate maintainers
name: 0942-complete-composite-key-equality-seek
status: accepted
tags:
  - index
  - perf
title: An equality lookup that covers a composite key probes its smallest bucket and intersects the other keys' postings
REFERENCES:
  - "[[adr/0018-concurrent-snapshot-reads]]"
  - "[[adr/0042-graph-memory-limit]]"
  - "[[adr/0063-lazy-string-index-postings]]"
  - "[[adr/0184-composite-key-smallest-bucket-probe]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0614-equality-match-lazy-postings-serve]]"
---

# 0942: An equality lookup that covers a composite key probes its smallest bucket and intersects the other keys' postings

## Context

A composite index is stored as independent per-property `(label, key)` pairs
([ADR-0063](./0063-lazy-string-index-postings.md), [ADR-0614](./0614-equality-match-lazy-postings-serve.md));
there is no tuple-keyed structure. [ADR-0184](./0184-composite-key-smallest-bucket-probe.md)
fixed the first-property flaw for uniqueness probes. Statement lookups still
carry it. Measured on a 200x200 `Cell` grid with an index on `(x, y)`, 40k
correlated lookups on v1.6.1:

| Spelling | Time | Seek reported |
| --- | --- | --- |
| `MATCH (r:Cell {x: l.x + 1, y: l.y})` | 0.62 s | `RANGE INDEX r:Cell(x)` |
| `WHERE r.x = l.x + 1 AND r.y = l.y` | 3.03 s | `RANGE INDEX r:Cell(x)` |

Probing the smallest bucket alone does not close the gap. Here every key has
200 nodes per value while the complete key matches one node, so the smallest
marginal bucket is still 200 candidates, each re-checked; the capped serve
already probes it. The uncapped declared serve does intersect, but builds a
hash set per key per lookup. Measured on this grid, a probe that streams the
smallest posting and tests each id for membership in the other keys' postings
answers the map form in 0.175 s, against 0.53 s.

Three places choose one property and drop the rest:

- **Lazy postings.** The serve streams the bucket of the alphabetically first
  key of the property map, whatever its selectivity. A low-cardinality first
  key makes every lookup re-check about N/k candidates, so a MERGE load grows
  quadratically.
- **Declared index, uncapped.** The serve builds one id set per property and
  intersects them, paying the sum of every bucket. The capped serve already
  streams the smallest bucket.
- **`WHERE` form.** Each `=` conjunct is its own single-property seek; the first
  an index serves wins and the other conjunct is only a residual check, so a
  complete key is never assembled. MERGE and the map form share the funnel
  that carries the whole map and are unaffected by this part.

Neo4j, checked with `EXPLAIN` on 2026.10.2, answers a predicate set that covers
every indexed property with one composite `NodeIndexSeek` in every spelling
(inline map, `WHERE`, `MERGE`, any property order, `$param`); a property outside
the index becomes a filter after the seek, and a subset of the indexed
properties is a label scan, not a seek.

## Decision

1. **Probe-intersection over the whole key.** A declared-index lookup that
   carries two or more sought keys streams the shortest posting among them
   (ties to the lowest key) under that pair's guard, taken first, and hands
   an id to the re-check only when every other key's posting also holds it,
   a hash membership test. The other pairs' guards are taken afterwards
   without blocking, so no guard is waited on while another is held; a pair
   a writer holds is left out of the intersection (the answer widens to a
   superset the re-check narrows), and a vanished pair falls to the scan.
   The survivors are re-checked against the full predicate as they stream
   and, with a cap, stop at `cap + 1`. No id set is built, so memory follows
   the answer and never a bucket
   ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)), and no
   structure is added: the postings already hold their ids in a hash set.
2. **Smallest bucket is the base.** The shortest posting is chosen exactly as
   [ADR-0184](./0184-composite-key-smallest-bucket-probe.md) chooses it, so a
   key whose other postings are unavailable still probes its smallest bucket.
3. **One serve for every spelling.** The declared serve, capped or not, and
   every spelling of the lookup share the probe. The equality conjuncts of
   one node variable that share its label set are collected into one property
   map and served through the keyed lookup the map form uses, so the `WHERE`
   form no longer ranks single-property seeks for equalities it can combine.
   Range, text and spatial seeks are unchanged. The lazy postings serve is
   not changed here: it keeps streaming the first key's bucket. Probing it
   needs a drain of each pair under a write guard and a membership structure
   its id slices do not offer, and a cold pair must not be built just to test
   membership because lazy pairs sit outside
   [ADR-0042](./0042-graph-memory-limit.md)'s charge; a later decision takes
   it up.
4. **Plan text.** The seek line names the composite index when the lookup
   covers its keys.

A lookup that supplies only some of a composite index's keys probes the
smallest of those keys' buckets and intersects the rest. Neo4j scans there;
the probe is cheaper than a scan, so the engines differ on purpose.

Bucket lengths are superset counts (superseded versions stay until the next
prune, [ADR-0018](./0018-concurrent-snapshot-reads.md)); both the choice and
the membership test over-approximate, and the re-check keeps correctness
independent of them.

This adds no executor fast-path rung and no predicate compiler: the same
re-check runs over a better-chosen and narrower candidate stream.

## Alternatives considered

- **Tuple-keyed composite posting.** One read, exact, no re-check. Not taken
  now: a new maintained structure (memory, dirty marking, garbage collection,
  lock order) while the probe already reaches the order of Neo4j's time on the
  measured case from the structures that exist. Revisit only if a measured
  shape still falls short.
- **Smallest bucket alone.** Rejected: on a key whose parts are each
  low-cardinality the smallest marginal bucket is not small, and the grid
  stays at about 0.5 s.
- **Keep the first key.** Rejected: a declaration-order accident decides a
  quadratic cost.
- **Intersect by building every bucket's id set** (today's uncapped declared
  serve). Rejected: it pays the sum of the buckets in hash-set inserts on every
  lookup; the probe pays only the smallest bucket plus membership tests.
- **Cost the composite key in the planner.** Out of scope: the planner has no
  composite statistic, the slowness is in the run-time serve, and per-key
  estimates already combine by exponential backoff. A later ADR may add it.

## Consequences

- A lookup over a complete composite key costs its shortest bucket plus one
  membership test per other key per candidate, in the map, `WHERE` and MERGE
  spellings alike, independent of key order.
- Proposed acceptance, to be measured by the implementing change: the grid
  above and the five-property MERGE load stay on one operator across inline
  versus clause `WHERE`, `$param` versus literal and reversed key order
  (`PROFILE` plan-shape assertions), answers equal a scan's, and peak memory
  does not grow with bucket size.
- Single-property lookups are unchanged.
