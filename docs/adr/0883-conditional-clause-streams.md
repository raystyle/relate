---
type: adr
area: engine
claim: 0de725eb6896818a6d6d9d9808a0637f14d2aee9
date: 2026-12-10
deciders: Relate maintainers
name: 0883-conditional-clause-streams
status: accepted
tags:
  - execution
  - streaming
title: The conditional clause consumes its input as a row stream and emits its output as one
REFERENCES:
  - "[[adr/0287-catalog-ddl-unit-output-in-next-chains]]"
  - "[[adr/0395-nested-evaluation-budget]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0660-clause-consumer-batch-stream-contract]]"
  - "[[adr/0859-eager-boundary-named-footprint-conflicts]]"
---

# 0883: The conditional clause streams

## Context

`WHEN … THEN … ELSE …` (the conditional clause, `exec_conditional`) is the
one clause arm that still holds its whole input and output
([ADR-0555](./0555-operators-stream-rows-never-accumulate.md),
[ADR-0660](./0660-clause-consumer-batch-stream-contract.md)). The arm
calls `stream.drain()`, runs the taken branch for each row into
per-branch buckets, flattens the buckets, and then clones the flat rows
once more to build the clause's `QueryResult` data. The dispatcher wraps
what comes back in `RowStream::held`. Measured on a release build, peak
RSS for
`UNWIND range(1, N) AS i RETURN i NEXT WHEN i % 2 = 0 THEN RETURN i AS x
ELSE RETURN -i AS x NEXT RETURN count(*) AS c` is about 340 MB at
N = 400,000, against about 20 MB for the same statement without the
conditional (about 800 bytes per row). Removing only the clone saves
under 6%: the held input, the buckets and the retained result are each a
full copy.

The `CALL { … }` arms already show the seam: the arm takes a `RowStream`
and answers a `RowStream` (a parked feed, or a batch-mapped stream), and
the consumer folds.

## Decision

1. **Input is a pulled stream.** `exec_conditional` takes the
   `RowStream` and pulls bounded batches (at most the ADR-0555 batch
   bound), never `drain()`.
2. **The taken branch runs per row, in input order, as the consumer
   pulls.** A batch's rows are evaluated in order; each row's predicates
   are tried in source order and the first true predicate wins, as today
   (a null or false predicate leaves the branch untaken, a non-boolean is
   the existing type error). The output of a batch is the concatenation of
   its rows' branch outputs, so emitted order is *input row order, then
   branch output order*. Streaming engages for every read-only
   conditional whose emitted order is observationally identical to
   branch-grouped order: single-branch conditionals (no `ELSE`), and
   multi-branch conditionals followed by an order-insensitive consumer
   (an `ORDER BY` projection without `collect`, or an ungrouped
   order-insensitive aggregation without `collect`). Multi-branch order-sensitive shapes keep branch-grouped
   order in charged buckets (ADR-0463) while still eliminating the second
   result-row clone via `concluding_part_result`.
3. **Output is a stream.** The arm answers `RowStream::map_batches`
   (ADR-0660's `pass` disposition): one input batch is in flight, and an
   early stop by the consumer stops the input.
4. **`QueryResult` data is built only where a result is the contract.**
   The conditional is the last clause of its part. When its part is the
   statement's result, the rows are the answer and are held once (the
   consumer's result vector) — the second clone goes away by reading the
   result data from the drained rows at the part's conclusion
   (`concluding_part_result`) instead of cloning them in the arm. When
   the part's output only seeds a following stage, no data is built; the
   arm records the columns (the planner's declared columns) only. The
   PROFILE tick counts emitted rows as they are pulled (ADR-0866's
   empty-means-not-counted rule is unchanged).
5. **A writing branch drains.** A branch body that writes the store never
   streams against a lazily pulled input: the arm drains its input first
   and runs the branches over the held rows, exactly like the `CALL`
   product's park admission (`call_product_parks`, one shared
   `clause_evidence` writes fact). Interleaving a body's writes with the
   upstream's pending reads is the hazard ADR-0859 names; the
   conditional's footprint does not currently include its branch bodies,
   so the drain decision uses the evidence walk, not the footprint.
6. **Error and cancellation.** An error in a predicate or a branch ends
   the stream (the existing `next_batch` rule); the statement fails with
   the same typed error and position as today. A cancelled or
   deadline-expired run is observed between rows through the same
   per-row check the arm performs now; no new check is added.
7. **The nested-evaluation budget is unchanged.** Each taken branch is
   one nested pass ([ADR-0395](./0395-nested-evaluation-budget.md)), so a
   conditional over more than 1,000,000 rows in one statement still
   refuses with `NestedEvaluationBudgetExceeded` — streaming does not
   raise that bound, and the memory test sizes N below it.

8. **Fusing row-producing `NEXT` boundaries around `WHEN`.** Because the
   parser emits a conditional as a standalone stage, `RETURN … NEXT WHEN …`
   and row-producing `WHEN … NEXT …` (where branches project named
   columns, never unit-output write-only `WHEN` stages which retain
   ADR-0287's single-row seed boundary) fuse in `next_fuse` into one
   clause list, so `UNWIND … RETURN … NEXT WHEN … NEXT RETURN count(*)`
   streams end-to-end through `RowStream` without materializing between
   stages. Writing conditionals still drain their input before running
   any branch (§5).

Not decided here: unfused `NEXT` boundaries (such as `UNION` or
unit-output stages) stay as they are.

## Consequences

- Peak memory of a read-only conditional followed by a folding
  consumer no longer scales with the input rows: it is one batch plus the
  consumer's fold state. A conditional whose part is the statement result
  still holds the answer once, which is the final page and exempt under
  ADR-0555.
- Output order is preserved for every query: multi-branch order-sensitive
  shapes (including `collect`) stay branch-grouped, while single-branch and
  order-insensitive consumers (`ORDER BY` without `collect`, or
  order-insensitive aggregates) stream in bounded batches.
- A writing conditional keeps today's drain, so its memory shape is
  unchanged (still charged).

## Proof

- Memory test, in the style of `order_by_top_k_bounds`: a conditional
  over `UNWIND range(1, N)` into a folding `NEXT` stage at two values of N
  (N and 4N, both below the nested-evaluation budget) refuses nothing and
  stays within a fixed pool; peak RSS independent of N, checked under a
  small `expression memory limit` where the old shape refused.
- Differential tests: same rows as the current implementation for
  single-branch, `ELSE`-only, no-`ELSE` skip, null predicate, mixed
  branches (order per 2), unit-body branches, writing branches.
- `PROFILE` plan-shape assertions: the clause's operator row counts equal
  the emitted rows, early `LIMIT` stops the input.
- Instruction-count A/B on the query-latency suite and a conditional
  micro-benchmark: no query worse than +5%.
