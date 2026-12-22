---
type: adr
area: engine
claim: bffa5afe7eb2423a9c8909187c30a70b3f03e3f4
date: 2026-12-10
name: 0866-unmeasured-profile-rows
status: accepted
tags:
  - observability
  - profile
title: PROFILE leaves an operator's Rows empty when the engine did not count them
REFERENCES:
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0359-single-plan-renderer-at-the-boundary]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
---

# ADR-0866: PROFILE leaves an operator's Rows empty when the engine did not count them

## Context

A fold answers a `MATCH` together with the `RETURN` or `WITH` after it and
never materializes the rows the `MATCH` matched
([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)). `PROFILE`
still reports a `Rows` figure for the `MATCH`'s operator
([ADR-0344](./0344-query-plan-node-tree-and-per-operator-metrics.md)), and the
plan compares it with the estimate: an actual more than ten times below the
estimate raises `EstimationMiss`.

Until the matched-rows tallies, every fold reported the folded row count (one,
or the group count) as the `MATCH`'s `Rows`, so a right estimate read as a
miss. The folds that count what they fold now report the rows their `MATCH`
matched: the 0-hop counts, the walk and trail-depth counts, the aggregate path
fold, the parallel pattern count and the shortest-path aggregates. Two folds
have no such number by construction:

- the **multi-source reachability fold** (`count(DISTINCT start)`,
  `count(DISTINCT target)`, and `WITH DISTINCT a, b RETURN count(*)` over a
  variable-length or fixed-length chain) computes reachability from 64-lane
  bitmasks and never counts the walks or trails that reach a node. The matched
  rows are the walks, which the sweep does not produce, and counting them is
  the work the fold exists to avoid;
- the **boolean existence probe** (`RETURN count(x) > 0` and the existence
  forms) stops at the first match, so the `MATCH` matched one row by
  construction and the true count is unknown.

For both, the folded row count (one) is still reported as the `MATCH`'s
`Rows`: a wrong number in a measured column, and a false `EstimationMiss`
whenever the estimate is above ten rows. `ClauseMetrics.rows` is a plain `u64`
in the executor's record, on the public plan node, in the wire types and in
the renderers, so there is no way to say "not counted". The plan already has
the precedent: an operator with no metrics at all omits its metric arguments
and every renderer shows the cell as `-`.

## Decision

1. **`rows` is optional.** The executor's clause record and the public
   `ClauseMetrics` carry `rows: Option<u64>`. `None` means the operator ran
   (its time, store reads and memory are still measured) but the engine did not
   count its rows.
2. **A fold that cannot tally reports `None`.** The multi-source reachability
   fold and the boolean existence probe set their head `MATCH`'s rows to
   unmeasured instead of the folded row count. Folds that tally keep reporting
   the number; a fold that gains a tally later switches from `None` to a
   number with no further contract change.
3. **Rendered as empty, never as a count.** Where `Rows` is `None`, the plan's
   `Rows` argument is omitted from the wire, an `actual.rows` field is
   `null`, and the table and every other renderer show the cell as `-`, the
   cell they already use for an operator with no metrics
   ([ADR-0359](./0359-single-plan-renderer-at-the-boundary.md): one renderer at
   the boundary).
4. **No estimation judgement without a measurement.** `EstimationMiss` and the
   ratio cell's warning marker take an optional actual; an unmeasured `rows`
   yields no warning and no ratio.
5. **Other metrics are untouched.** Time, store reads and memory of the same
   operator stay measured and reported.
6. **Clients.** Every client that models the plan's actual rows (the Rust and
   C surfaces, the Go, Java, Swift, .NET, JavaScript and Python plan types, the
   WASM bindings) represents an unmeasured `Rows` as absent, and its
   specification and client reference say so in the same change.

## Consequences

- A `PROFILE` reader can tell "this fold did not count its rows" from "this
  operator produced one row", and no fold reports a number it did not measure.
- Every surface that exposes the operator's rows changes shape: an integer
  becomes an optional one. Callers that read the field as a plain integer must
  handle absence; this is why the change is decided here rather than riding a
  fix.
- The change is additive on the wire (a field present for every measured
  operator is absent for an unmeasured one), and the `-` cell already exists.
- Statements that previously showed a false `EstimationMiss` through these two
  folds no longer do.

## Alternatives considered

- **Keep reporting the folded row count.** Rejected: it is what makes a right
  estimate read as a miss and hides the seek's selectivity.
- **Fill in the plan's own estimate.** Rejected: a fabricated number in a
  measured column.
- **Make the reachability fold count walks.** Rejected: it exists precisely to
  avoid enumerating them.
- **Suppress `EstimationMiss` on every folded operator.** Rejected: it hides a
  real miss on the folds that do tally, and leaves the wrong `Rows`.
