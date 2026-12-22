---
type: adr
area: engine
claim: 3bd8f2f8d05831419b8f6b17e312abe6e976c4aa
date: 2026-12-20
deciders: the maintainers
name: 0956-ordered-distinct-facet-reads-one-node-per-key
status: accepted
tags:
  - executor
  - index
  - perf
title: A distinct facet page reads one live node per key of an ordered range index
REFERENCES:
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0660-clause-consumer-batch-stream-contract]]"
  - "[[adr/0853-index-ordered-scan-stops-an-order-by-limit-window]]"
---

# ADR-0956: A distinct facet page reads one live node per key of an ordered range index

## Context

`MATCH (n:L) WHERE n.p IS NOT NULL RETURN DISTINCT n.p AS v ORDER BY v LIMIT 5`
is a facet picker: it wants the first five different values of an indexed
property. [ADR-0853](./0853-index-ordered-scan-stops-an-order-by-limit-window.md)
gives an `ORDER BY n.p LIMIT k` window an ordered index source and stops it
at a bucket boundary once the window is full, but it declines ordered
`DISTINCT`: the first-seen `DISTINCT` pass ([ADR-0660](./0660-clause-consumer-batch-stream-contract.md))
and the sort both see every row, so a 100 000-node label holding 100 distinct
values reads all 100 000 nodes to return five keys, even with a RANGE index on
`(L, p)`. Within a bucket every member projects the same row, so reading a
whole bucket to learn its key is pure waste.

## Decision

A `MATCH` clause is served by a **facet read** when all of these hold, and
otherwise runs exactly as before:

1. The clause is one plain node pattern `(n:L)` with one input row, no
   `OPTIONAL`, no cap and no fold riding it, and its only filter is one or
   more `n.p IS NOT NULL` conjuncts on the key.
2. The clause's suffix is exactly one terminal `RETURN DISTINCT` of the bare
   key `n.p` (aliased or not) alone, with one `ORDER BY` key resolving to that
   same key (ascending or descending), a `LIMIT`, optional `SKIP`, and bounds
   that resolve alike for every row. An aggregate, `GROUP BY`, `*`, second
   item, second key or a `WITH` declines.
3. The ordered index arm of ADR-0853 serves the key: a complete RANGE index
   whose order map is one `Int` or one `String` family, read over the exact
   committed base (no pending writes, no pinned older snapshot), with no
   property defaults declared.

The clause's output is then **one live node per distinct key**, for the first
`skip + limit` keys in key order (reversed for `DESC`), bound to the pattern
variable. Each key is probed through its first posting under the index guard;
only a stale first posting (superseded, deleted, or moved to another key at
the statement snapshot) makes the walk recheck that one key's remaining
members, and a key with no live member is skipped. The projection that
follows is unchanged and still deduplicates, orders, skips and limits those
few rows, so a wrong early stop is the only way the read can change an
answer. A statement whose clause carries a sink projection projects each
representative as the walker's sink does.

**Why only the bare null guard.** A residual predicate (`n.j > 390`, a range
bound on the key) can reject the representative of a key that another member
of the key satisfies, so one node per key no longer decides the key. Those
shapes, a null-producing unguarded `DISTINCT` (the index posts no nulls), a
mixed `Int`/`Float` or temporal column, a view with its own writes, an
unbounded page, and `LIMIT 0` keep their ordinary path.

### Why no new bespoke rung

Generalize before specializing: (a) the composable operators cannot express
this. `Scan`, `Filter`/`NodeBytecode` and the first-seen `DISTINCT` pass
consume a candidate list in which every member of a key is a separate
candidate, and order is not a property a scan carries; a distinct page cannot
stop at `s + k` keys while any member of an earlier key is unread. What is
missing is a candidate *source* that offers one member per key, and ADR-0853's
ordered index arm already is the source of keys in order. (b) The read adds no
kernel, no predicate or expression compiler and no pattern-dispatch rung: it
consumes the ADR-0853 arm unchanged for eligibility, adds one walk step
beside `next_ordered_bucket_at` (the key's first live member instead of the
bucket), and sits at the one place the operator ladder already hands a clause
to the walker. It subsumes no existing bespoke rung and deletes none: it
shares ADR-0853's source and the walker's rows. Its follow-up is the
unification ADR-0853 already names: fold the distinct-key step into the
funnel's ordered source behind a bounded distinct window container, which
retires this ladder entry.

## Consequences

- `RETURN DISTINCT n.p ORDER BY n.p [SKIP s] LIMIT k` over a proven-non-null
  RANGE-indexed key reads about `s + k` nodes (`PROFILE` node reads; a key
  whose first posting is stale adds its other members) instead of the label, with transient memory of `s + k` rows. A page past the last
  key reads one node per key and answers nothing.
- The clause's output is a small closed result: at most `skip + limit` rows (one per key), each charged to the workspace as it is kept, so it falls under ADR-0555's final-page exemption and its two functions are entries in the executor `Vec<Row>` allowlist.
- The displayed operator stays the label scan, as with ADR-0853: the arm is
  observable as the node-read count.
- No public surface changes: no syntax, flag, result shape or error text.
  A differential suite compares every shape against the unindexed plan.
- Declined, documented, and unchanged in behavior: residual predicates and
  range bounds on the key, unguarded `DISTINCT`, further items or keys, a
  `WITH` window, expression keys, mixed-family columns, transactions holding
  writes, `OPTIONAL MATCH`, multiple patterns. A residual predicate that is a
  function of the key alone is the first extension.
