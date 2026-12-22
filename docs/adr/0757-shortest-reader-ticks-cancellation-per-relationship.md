---
type: adr
area: engine
claim: 76744aa42d729d9284594ee52d99ff7e8b3ff7e1
date: 2026-12-02
deciders: Relate maintainers
name: 0757-shortest-reader-ticks-cancellation-per-relationship
status: accepted
tags:
  - executor
  - perf
title: The shortest-path reader samples cancellation per relationship through one batched tick add
REFERENCES:
  - "[[adr/0111-engine-bounded-execution]]"
  - "[[adr/0656-batched-hop-read-for-shortest-search]]"
---

# 0757: The shortest-path reader samples cancellation per relationship through one batched tick add

## Context

[ADR-0656](./0656-batched-hop-read-for-shortest-search.md) moved the
shortest-path search's cancellation tick from one per followed
relationship to one per *node entry*, reasoning that "the kill latency is
therefore at most 1024 node entries … it does not grow with the number of
nodes expanded." The bound is stated in entries, but the work an entry
does grows with the node's degree: one hub entry follows the node's whole
adjacency. On a two-level fan of width `fan` the bidirectional pair
search's dominant phase is the hub layer — `fan` entries, each following
`fan` relationships — so 1024 entries span up to 1024 × `fan`
relationships of work between two token reads. The kill latency grows
linearly with degree, and the wall-clock claim is false.

`cancellation::cancelling_inside_a_shortest_path_search_errors_promptly`
pinned the pre-0656 contract — "the search ticks once per relationship it
follows, so it returns within one sampling window of the cancel" — and
went red on main (feature-bundles engine-no-parquet, run 46895175462):
the cancelled search ran to 145 ms past a 20 ms cancel against a 276 ms
un-cancelled control, breaching its `< control / 2` bound, reproducibly
across retries. Local reproduction with the cancel landing 2 ms into the
search confirms the structure, not runner noise: un-cancelled 344 ms at
fan 1200, cancelled run observed at 130 ms (0.38 × the whole search); the
observation latency scales with the fan, because the first sampled token
read after the cancel sits 1024 entries away — inside or beyond the hub
layer.

## Decision

- The sampled window counts **relationships**, not node entries, for the
  shortest-path search's batched hop reader
  (`relate-executor/src/shortest/mod.rs`, `each_hop_batch_along`): the
  node entry ticks once (a zero-degree entry still polls), and each
  `HOP_BATCH` batch of resolved hops ticks once **per relationship in the
  batch** — through one batched add, not a per-relationship loop.
- The batched add is `ExecGraph::cancel_ticks_n(n)` beside
  `cancel_tick` in `relate-executor/src/overlay/mod.rs` — the single home
  of the sampling policy gains its batch form: one workspace poll, one
  counter update, and a boundary-crossing check
  (`ticks & CANCEL_SAMPLE_MASK < n`, correct for every `n`: a span at
  least the window long always crosses a boundary). `cancel_tick()` is
  `cancel_ticks_n(1)`; the 1024-tick window, the statement-wide counter
  and the sampled token read are unchanged.
- Kill latency is therefore bounded by one sampling window plus one
  batch — at most `CANCEL_SAMPLE_INTERVAL + HOP_BATCH` ≈ 1280 followed
  relationships past the cancel — independent of node degree, runner
  speed and plan shape, restoring
  [ADR-0111](./0111-engine-bounded-execution.md)'s "checks the token …
  in long loops" for the hub case.
- The reader stays the one owner of the tick
  ([ADR-0656](./0656-batched-hop-read-for-shortest-search.md)'s ownership
  rule): callers keep their own tick only where they enter a node without
  calling the reader (`layered.rs`'s trail enumeration, `class_walk.rs`'s
  recorded hops) — those sites are unchanged.
- `hop_reader_tests.rs` pins both cadences: a cancelled 50 000-degree hub
  read stops within one window of relationships (the exact regression —
  the per-entry cadence walks the whole adjacency), and a search whose
  counter is placed on a window boundary stops at the entry tick before
  following any relationship.

## Alternatives considered

- **Keep the per-node-entry tick** ([ADR-0656](./0656-batched-hop-read-for-shortest-search.md)
  as written). The latency premise is disproven above; a hub's single
  entry can cover unbounded work, so the token read can sit a whole hub
  layer away. Rejected — the integration test's bound is the contract.
- **A per-relationship loop of `cancel_tick()` calls inside the batch.**
  Semantically identical to the batched add but pays the workspace poll
  and counter update once per relationship — the per-edge overhead
  ADR-0656 removed. The batch add reaches the same token-read points at
  1/`HOP_BATCH` of the polls. Rejected as strictly dominated.
- **One tick per batch** (tick `cancel_tick()` once per `HOP_BATCH`
  slice). The window then counts batches: kill latency up to 1024 × 256 ≈
  262 000 relationships. That fails the same integration bound whenever
  the test's calibration ladder stops at its 300-wide rung — a runner
  just slow enough that the 300 fan already reaches the 200 ms target
  (total walk ≈ 364 000 relationships; the window alone is 72 % of it).
  Rejected — the bound must not depend on which rung calibration picks.
- **Loosen the integration test's comparative bound instead.** Masks the
  regression the test exists to pin: a hub-heavy search would keep
  running ~half its full duration past a cancel. Rejected.

## Consequences

- A cancelled shortest-path search returns within ~1280 followed
  relationships of the cancel at every node degree; the failing
  integration test passes with the cancelled run at the cancel latency
  plus a fraction of a millisecond, not half the control.
- The reader's hot loop pays one extra poll per 256-hop batch (the
  `cancel_ticks_n` add and check), keeping ADR-0656's measured batching
  wins — the guard and endpoint-resolution batching that motivated it are
  untouched.
- Every reader consumer (`pair`, `layered`, `multi_source`, `reach`,
  `class_walk`'s adjacency arm) inherits the per-relationship window
  without its own tick, per the unchanged ownership rule.
- [ADR-0656](./0656-batched-hop-read-for-shortest-search.md)'s
  cancellation-polling clause is revised by this ADR; its batching
  decision stands.
