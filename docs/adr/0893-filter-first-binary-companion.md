---
type: adr
area: engine
claim: 117858fed111dfa4173d916d62019140e39102f4
date: 2026-12-11
deciders: Relate maintainers
name: 0893-filter-first-binary-companion
status: accepted
tags:
  - executor
  - index
  - perf
  - search
title: Filter-first binary companion — the popcount sweep is gated by the survivor mask
REFERENCES:
  - "[[adr/0063-lazy-string-index-postings]]"
  - "[[adr/0111-engine-bounded-execution]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0801-vector-companion-overfetch-default]]"
  - "[[adr/0879-parallel-vector-scan]]"
  - "[[adr/0892-filter-first-vector-search]]"
---

# 0893: Filter-first binary companion — the popcount sweep is gated by the survivor mask

## Context

[ADR-0892](./0892-filter-first-vector-search.md) made the filtered exact
vector scan filter-first and explicitly left the binary companion's stage 1
a full-population estimate sweep (its point 9). A filtered `SEARCH` served
by the companion
([ADR-0424](./0424-vector-binary-companion.md),
[ADR-0801](./0801-vector-companion-overfetch-default.md)) still estimates
every coded row by AND-and-popcount and reads a row's filter properties
lazily, only when the estimate window would retain it
([gh #1743](https://github.com/relatedb/relate/issues/1743)). At 1,000,000
x 1024 the sweep is the companion's dominant cost (~16 ns/row, ADR-0801's
1.6 ms at 100,000), and a 1%-selective filter pays it in full.

Two facts make the cheap path a composition again. The companion's codes
are positional — one `ids` vector parallel to the sign-bit words and
scalars — so stage 1 must visit every row, but a 1-bit survivor test per
row (~1 ns, sequential, the mask L2-resident at 125 KiB per 1M ids) can
skip the `ceil(d/64)`-word popcount for every non-survivor. And the
score-first stage-1 window already IS the top-`width` survivors by
estimate: `TopWindow::push_if_passes` evaluates the filter only when a row
beats the window bar, and a failing row never occupies a slot. A pre-built
survivor mask that never under-admits therefore yields a bit-identical
window, not an approximate one.

## Decision

The binary companion engages a **filter-first** arm under the same switch
and the same prepared-filter grammar as ADR-0892: the survivor set is
computed once, up front, as a `SemiMask` (one bit per id, the join
engine's sideways-information-passing bitset), and stage 1 gates each
coded row's popcount on it.

1. **One pre-filter policy, shared with ADR-0892.** The companion arm
   reuses the exact path's eligibility gate, the synthesized single-label
   ask, `search_filter_conjuncts` (every conjunct the prepared filter's
   once-evaluated value), the candidate funnel
   ([ADR-0063](./0063-lazy-string-index-postings.md) lazy equality
   postings or declared RANGE pairs), and the `ZeroHopScan`/
   `ZeroHopFilter::select_into` residual bytecode re-check
   ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)). Served
   answers are `Superset`, so the re-check always runs and the mask is the
   exact survivor set. The identity filters' `Ids` shape, a pre-bound
   binding variable, a multi-label or relationship index, and pending
   writes decline — the last two already decline the whole companion
   (`single_label_exact_view`), the rest fall through to the score-first
   companion.

2. **The mask is a `SemiMask` built from the served id list.** The
   surviving ids of the served list (bytecode re-checked, in
   `BATCH_ROWS` chunks) are collected and set into the mask's dense
   bitset — span/8 bytes, capped at 1 MiB, 125 KiB per 1M ids, with the
   sparse `IdSet` fallback — charged through the mask's own
   `WorkspaceCharge` plus a transient charge for the survivor vector
   ([ADR-0463](./0463-expression-allocation-budget.md)). No global
   survivor state outlives the search
   ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)). Stage 1
   then sweeps `companion.rows()` once, testing one mask bit per row
   before the estimate: a non-survivor costs the bit test, a survivor
   costs the test plus the popcount. Stage 1's lazy filter gate is
   dropped under the mask — the mask is the gate — and stage 2 keeps the
   prepared `PreparedSearchFilter` gate as the admission authority (the
   ADR-0892 point-5 shape), so even a hypothetical over-admission cannot
   change the answer.

3. **Only a served id list engages, under the companion's own bound.**
   The companion's score-first alternative is cheap per row, so the
   asymmetry that forbids declining the label-stream arm in ADR-0892
   point 6 does not exist here. A label-stream fallback (an index-less
   range) declines: its mask build is a full label filter pass at
   `c_f ≈ 31 ns/row` (ADR-0892's measurement), which exceeds the saved
   popcount sweep (`c_b = ceil(d/64)` ns/row — 16 ns at d = 1024) until
   d ≈ 2048. A served list of `n` ids engages while
   `n ≤ f*_comp(d) · N` (`N` the O(1) label count) with

   `f*_comp = (c_b − c_t) / (c_f + c_i + c_b)`,

   equating the arms' costs: filter-first pays the mask build
   (`n · (c_f + c_i)`, the re-check plus the bit insert at `c_i = 2`),
   the gated sweep (`N · c_t` bit tests at `c_t = 1`, plus `n · c_b`),
   while score-first pays `N · c_b`. With the ADR-0892/ADR-0801 measured
   constants: f*_comp ≈ 0.30 at d = 1024, ≈ 0.13 at d = 384, and 0 at
   d ≤ 64 — a narrow code (one or two words) costs ~the bit test, so
   nothing engages and nothing is lost. The lazy filter reads the
   score-first arm pays on window admissions (`width · ln(N/width)` reads
   of `c_f`) and the exact reads of non-survivor uncodable carriers are
   savings the bound ignores — it is conservative.

4. **The uncodable carriers gate on the mask before their exact read.**
   Score-first exact-scores every uncodable carrier and filter-gates only
   at window admission; filter-first skips a non-survivor carrier before
   its property read. The survivor carriers' scores and admissions are
   unchanged.

5. **The answer is bit-identical to the score-first companion.** "The
   same answer" here is exact, not approximate: identical ids, identical
   `f64` score bits, identical id-ascending tie order. The score-first
   stage-1 window is the top-`width` survivors by estimate (a failing row
   never occupies a slot, so the window ranks survivors only); the masked
   window is the top-`width` of the same survivor set under the same
   total order (estimate rank, then id ascending) — the same set. Stage 2
   reranks the same survivors with the same exact kernel and the same
   authority gate. The approximate-ids/exact-scores contract of
   [ADR-0801](./0801-vector-companion-overfetch-default.md) is untouched:
   the returned ids remain approximate *relative to the exact scan*, with
   recall set by the ef24-floored `expansion × limit` width; what changes
   is only which rows the sweep spends popcounts on. Under-admission by
   the mask is the one hazard, excluded by construction (funnel
   `Superset` answers, the residual bytecode re-check, and the gate
   sharing the one comparison and membership implementation) and pinned
   by differential tests across value types and seeds — the ADR-0892
   point-5 discipline, plus recall measurements of the filtered companion
   against the exact filtered answer on clustered and uniform stores.

6. **The switch, the counter, and cancellation are ADR-0892's.**
   `RELATE_VECTOR_FILTER_FIRST` gates both arms; the `test-hooks` label
   deny-list drives the in-process A/B, and a companion-arm engagement
   counter (`take_vector_filter_first_companion_scans`, label-keyed,
   beside ADR-0892's) proves engagement. The mask build charges the
   cancellation window through `select_into`'s per-row ticks; the gated
   sweep keeps stage 1's per-1024-row charge
   ([ADR-0111](./0111-engine-bounded-execution.md)).

7. **The companion's morsel parallelism stays a separate change.**
   [ADR-0879](./0879-parallel-vector-scan.md)'s second pull request (the
   pool drive for the companion's two stages) is deliberately not folded
   in: the mask gate is per-row and order-independent, so the pool drive
   composes with it unchanged — each worker gates its own morsel's rows
   on the shared read-only mask. Landing it here would couple two
   independently decline-able paths into one review.

## Alternatives considered

- **Per-row code lookup by survivor id** through the companion's
  `pos` index instead of a mask-gated sweep. Rejected with numbers: a
  hash lookup costs ~30 ns and misses cache, against ~1 ns for the
  sequential bit test on an L2-resident mask — the lookup wins only below
  ~3% selectivity (at 1% of 1M: ~0.3 ms against ~1.0 ms) and loses above
  it (at 50%: ~15 ms against ~9 ms), the crossover difference is
  sub-millisecond, and it needs a new positional accessor on `Companion`
  (today `pos` is private and `rows()` the only iteration). One code path
  beats two.
- **Gate the label-stream arm too** (build the mask from a full label
  filter pass). Rejected with the point-3 numbers until d ≈ 2048; the
  bound's shape admits a later arm if a wide-dimension profile asks for
  it.
- **Materialize the survivors as an id list and intersect** instead of a
  bitset. Rejected: the mask is 1 bit per id against 8 bytes, self-
  charges through the existing `WorkspaceCharge` seam, and its
  `contains` is the sweep's inner op.

## Consequences

- A filtered companion search over a selective, postings-served filter
  costs ~the survivors' popcounts plus one bit test per coded row.
  Measured on the reference shape (100,000 x 1024, clustered synthetic
  corpus, 20 queries, release build, same machine, ef24): at 1%
  selectivity p50 drops from 21.2 ms to 0.75 ms (28x), at 0.1% from
  37.9 ms to 0.36 ms (106x) — the score-first arm's cost is the full
  sweep plus the lazy filter reads on window admissions, which dominate
  it; the bound (point 3) ignores those reads, so it is conservative.
  Low-dimension indexes (d ≤ 64) never engage and are byte-identical to
  today.
- A declined probe is not free: the engagement bound reads the served
  list's length, so a filter whose served list overshoots the bound pays
  one funnel serve (measured ≈ +4.8 ms per search at 50,000 served ids on
  the reference shape, against a 2.6 ms score-first search) before
  falling through. A count-only funnel ask would cut the probe to O(1)
  per value; it is a follow-up, not part of this change. The exact arm
  (ADR-0892) pays the same probe, amortized against its far larger
  score-first cost.
- The filtered companion's answer is bit-identical to the score-first
  companion's, pinned by differential tests (the ADR-0892 oracles: the
  deny-list arm and the uncommitted-write arm); the recall contract stays
  ADR-0801's, re-measured for the filtered case: recall@10 against the
  exact filtered answer at ef24 is 0.985 at 1% and 1.000 at 0.1%
  selectivity on the reference shape (and 1.000 at both on the 4,000-row
  CI corpora, clustered and uniform); at 50% the mask declines and the
  synthetic clustered corpus shows ADR-0801's documented degenerate-data
  recall (0.015) — identical, bit for bit, to the score-first companion's.
- `PROFILE`'s serving-path counter is still `companion`, and the
  `VectorScanFilterFirst` counter (ADR-0894) covers the masked arm: it is
  set exactly when the survivor mask served the sweep — a declined mask,
  and a mask built for a companion that then declines the read, report
  `filter_first: 0`. Db Hits shift (the mask build reads filter
  properties; non-survivor vectors are never read) exactly as ADR-0892's
  do. No new wire key.
- Peak memory grows by the mask (≤ 1 MiB dense, 125 KiB per 1M ids) plus
  the transient survivor vector (≤ f*_comp · N ids), both charged.
- An unselective served list (`n > f*_comp · N`), a label-stream filter,
  an identity filter, a pre-bound binding, pending writes, or the switch
  off all serve today's score-first companion unchanged.
