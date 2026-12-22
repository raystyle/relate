---
type: adr
area: engine
claim: 26f2e43d0c63861d03f72fcf44427c6b9489efbc
date: 2026-12-09
deciders: Relate maintainers
name: 0853-index-ordered-scan-stops-an-order-by-limit-window
status: accepted
tags:
  - executor
  - index
  - perf
  - planner
title: An index-ordered node scan stops an ORDER BY … LIMIT window early
REFERENCES:
  - "[[adr/0018-concurrent-snapshot-reads]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
---

# 0853: An index-ordered node scan stops an ORDER BY … LIMIT window early

## Context

`MATCH (n:L) WHERE n.p IS NOT NULL RETURN n.p ORDER BY n.p LIMIT 10`
holds ten rows in the bounded top-k window ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md))
but still reads every `:L` node: the label scan hands the window all
500 000 candidates and the window discards 499 990 of them. A RANGE index
on `(L, p)` changes nothing, although the index already holds the values
in key order. Only an ascending `id(n)` window over a bare node scan stops
early today.

Neo4j 2026.10 keeps the index order as a property of the row stream and
consumes it downstream. With `n.p IS NOT NULL` (or any null-rejecting
predicate on the key) the plan is an ordered `NodeIndexScan` into `Limit`
— about `limit` rows read, `SKIP s LIMIT k` reads `s + k`, `DESC` walks
the index backwards, a residual predicate stays a `Filter` above the
ordered scan, and a second key becomes a partial top-k over the prefix
order. Without an existence guarantee the index cannot be used (the nodes
lacking the property are not in it), so the plan is a label scan plus a
top-k, exactly Relate's today. `OR` with a null-tolerant arm and an
expression key (`ORDER BY n.p + 0`) also stay on the scan.

The seek decision is made at execution time, per start node, in the
candidate funnel (`pattern_walk/candidates`); the planner only narrates
the plan from the same facts.

## Decision

The candidate funnel gains one source: an **ordered index arm**. It serves
a start node scan when all of these hold, and otherwise the clause runs
exactly as before:

1. The start variable is unbound, labelled `L`, and the statement's sink
   is an ordering window whose **first key is the bare property `n.p`**
   (ascending or descending; further keys allowed).
2. A RANGE index on `(L, p)` serves: its order map is complete
   (`order_is_complete`: no equality-only side map, no unbounded
   temporals, no unposted NaN) and both ends of the map are the same
   `Int` variant or the same `String` variant, the gate the min/max reads
   already use. A column that mixes `Int` and `Float` keys, or holds
   durations, zoned temporals or any other key family declines: the index
   key order is not the `ORDER BY` order there.
3. **The key is known non-null.** Either a top-level conjunct of the
   clause's own `WHERE` (or inline pattern predicate) is null-rejecting on
   bare `n.p` — a comparison, `IN`, `STARTS WITH`, `ENDS WITH`,
   `CONTAINS`, `=~` or `IS NOT NULL` with `n.p` as a direct operand, an
   `AND` with such a conjunct, an `OR` whose every arm is such a
   predicate, or a `NOT` over a bare comparison (a negated compound or
   `IN` can be true for a null key). A
   predicate that wraps the key in a function or expression
   (`coalesce(n.p, 0) > 1`, `n.p + 0`), `IS NULL`, and an `OR` arm that
   does not constrain `n.p` do not count.

The arm yields candidates lazily in key order (reversed for `DESC`), each
key bucket sorted by node id so ties arrive in the order a stable sort over
the id-ordered scan would give them. Each candidate is re-read at the
statement snapshot and its property compared with the posted key before it
is offered (the index is a per-version superset, [ADR-0018](./0018-concurrent-snapshot-reads.md)),
and node ids posted under more than one key are offered once.

The ordering window is **kept**: it still sorts and applies `SKIP`/`LIMIT`,
so a wrong early stop is the only way the arm can change an answer. The
sink gains one saturation hook beside the id-ordered one, both read as an
`OrderBasis` (`id(n)` ascending, or `n.p` either way): the walk stops at a
bucket boundary when the window is full. Every later bucket is strictly
worse on the first key than every row seen, so no later row enters the
window; ties inside a bucket are all read, so later keys and arrival order
still decide them. The hook
is forwarded through the profiling and tracked-optional `RowFold` wrappers,
and a clause served this way is steered onto the walker, as the id-ordered
window already is, because the batch and kernel rungs build a row per
candidate.

The view must see the committed base alone (no pending writes, no write
window, no pinned older snapshot — the same exactness the index min/max
reads require): the order map's completeness is a statement about the
latest committed state. Within such a view the walk may run over concurrent
commits, because every candidate is re-read at the statement snapshot. A
view with its own writes scans.

Plan narration is unchanged: `EXPLAIN` already shows a label scan for the
range-index seeks the funnel serves, and the arm is observable as the
`PROFILE` node-read count. An existence-constraint non-null proof and a
walk start seeded from a range bound on the key are follow-ups.

### Why no new rung

Generalize before specializing: the composable operators (`Scan`, `Filter`,
`NodeBytecode`, the top-k window) cannot express "stop reading the source
when the window is full", because candidates are a materialized list and
order is not a property a scan carries. The arm adds a candidate *source*
to the existing funnel and one saturation hook to the existing sink; it
adds no kernel, no expression compiler and no pattern-dispatch rung. The
id-ordered window early stop is the same shape — an ordered source plus a
saturation hook — and is the first candidate for unification onto this
hook in a follow-up.

## Consequences

- `ORDER BY n.p LIMIT k` over a proven-non-null indexed key reads about
  `skip + k` index entries (more under a selective residual filter) instead
  of the whole label, with the same memory bound; `DESC` reads from the
  other end.
- Correctness never depends on the walk order except through the early
  stop, and the early stop is gated on single-variant complete order maps.
  A differential suite compares every shape against the unindexed plan.
- Declined, documented, and unchanged in behavior: no non-null proof,
  expression or function keys, `OR` arms that do not constrain the key,
  mixed `Int`/`Float` columns, durations and zoned temporals, `NaN` values,
  relationship scans, multiple patterns, `OPTIONAL MATCH`, and ordered
  `DISTINCT`/aggregation (follow-ups).
- A key read through a projected alias (`RETURN n.k AS k ORDER BY k`)
  keeps the scan; a key written `n.p` over a whole-node or property item
  is served.
- A highly selective residual predicate can make the ordered walk read much
  of the index; an unordered label scan has the same worst case, so the
  arm never reads more candidates than the scan it replaces. A range bound
  on the key (`n.p > c`) does not yet start the walk at the bound: the walk
  begins at the first key and the predicate rejects the keys below it.
