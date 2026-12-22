---
type: adr
area: engine
claim: ca9a595c260269cd88f77b283baecda662a84a90
date: 2026-12-11
deciders: Relate maintainers
name: 0892-filter-first-vector-search
status: accepted
tags:
  - executor
  - index
  - perf
  - search
title: Filter-first vector search — the exact scan pre-filters on the search filter
REFERENCES:
  - "[[adr/0063-lazy-string-index-postings]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0791-parallel-morsel-driven-execution]]"
  - "[[adr/0801-vector-companion-overfetch-default]]"
  - "[[adr/0879-parallel-vector-scan]]"
---

# 0892: Filter-first vector search — the exact scan pre-filters on the search filter

## Context

A filtered vector `SEARCH` —
`SEARCH n IN (VECTOR INDEX idx FOR $q WHERE n.userId = $u LIMIT k)` —
scored every row of the index's label population and evaluated the filter
only on rows the top-k window would keep ([gh #1743](https://github.com/relatedb/relate/issues/1743)).
The filter is a pre-ranking gate by contract (the `LIMIT` counts
survivors), so the answer was always correct; the cost was not: a
1%-selective equality filter on a 100,000-row, 64-dimensional index
measured slower (136–166 ms) than the unfiltered search (~125 ms)
because the filter added a per-survivor read on top of scoring all
100,000 rows. The filtered search should cost ~the surviving rows, not
the whole label.

Three existing engines make the cheap path a composition, not a new
operator: the zero-hop morsel kit compiles a node's `WHERE` conjuncts
into `NodeBytecode`
([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)) and
filters id batches without materializing records; the candidate funnel
serves property equality, `IN` and range conjuncts from declared RANGE
pairs or the lazy equality postings of
[ADR-0063](./0063-lazy-string-index-postings.md), falling back to a label
stream; and the exact vector scan already runs on the canonical morsel
pool with a per-worker bounded window
([ADR-0879](./0879-parallel-vector-scan.md),
[ADR-0791](./0791-parallel-morsel-driven-execution.md)).

## Decision

The exact node-index vector scan engages a **filter-first** path when
the search carries at least one filter: the filter conjuncts pre-reduce
the candidate stream on the same pool pass that scores the survivors,
so a row's vector is read and scored only when its filter properties
pass. One concern, one change; the companion's stage 1 and the
EXPLAIN/PROFILE marker are follow-ups (below).

1. **The filter grammar is exactly the existing search-filter grammar.**
   Filter-first consumes the same prepared filter set the score-first
   gate evaluates; it admits nothing the score-first gate rejects and
   rejects nothing it admits.
   String and datetime `=`/`IN` equality and `<`/`<=`/`>`/`>=` range
   filters qualify, as do `IS [NOT] NULL`. String operations
   (`STARTS WITH`, `ENDS WITH`, `CONTAINS`, `=~`), `OR` and general
   `NOT` remain outside the search-filter grammar itself — admitting
   them is a dialect decision for a separate preview feature, not a
   rider on an execution-path change.

2. **Conjuncts are synthesized from the prepared filters, never
   re-evaluated.** One helper beside `prepare_search_filters` maps each
   `PreparedSearchFilter` to the `Expr` conjunct the bytecode kit and the
   candidate funnel compile (comparisons to `Expr::Binary`, existence to
   `Expr::Unary(IsNull/IsNotNull)`, property-`IN` to
   `Expr::Binary(In)`), carrying the prepared filter's own once-evaluated
   right-hand value as `Expr::RuntimeValue`. The pre-filter therefore
   cannot diverge from the gate's one preparation: a nondeterministic
   call is sampled once at preparation and never re-sampled per worker,
   a right-hand side that read the input row (the flipped
   `q.rating <= p.rating` form) is already folded into the value for this
   row's search, and the front's `NOT <property>`→`= FALSE` and
   flipped-operand rewrites are already applied. The one prepared form
   without a property conjunct — the identity filters' shared `Ids`
   shape — declines filter-first to score-first.

3. **The candidate stream is the funnel's, with a streaming scan
   tail.** The pre-filter asks the funnel for a synthesized single-label
   node pattern (the index's one label, the SEARCH binding variable)
   plus the synthesized conjuncts. When a declared RANGE pair or a warm
   or newly built lazy equality pair serves a conjunct, the stream is
   the served id list and the label pass is skipped; an index-less range
   falls back to the label stream, which the funnel answers as the
   streaming `LabelUnion` rather than a materialized id list, so the
   engagement bound (point 6) can tell a served subset — whose length is
   a selectivity estimate — from the population pass, whose length is
   not. Served answers are `Superset` by contract, so the residual
   bytecode re-check always runs.

4. **Filter and score fuse in one pool pass.** Each worker prepares a
   `ZeroHopFilter`, selects the surviving ids of each morsel into one
   bounded batch (≤ `BATCH_ROWS`), and feeds them through the exact
   scan's existing `fold_ids` into its own `limit`-sized `TopWindow`;
   the coordinator merges windows under the same total order as
   [ADR-0879](./0879-parallel-vector-scan.md). No global survivor
   vector is ever built ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md));
   per-worker scratch (window + one survivor batch) is charged through
   `WorkspaceCharge` in the pool's `per_worker_bytes`
   ([ADR-0463](./0463-expression-allocation-budget.md)). The serial
   fallback is the same body over `BatchSource::Serial`, so `wasm32`
   and single-threaded runs take it unchanged.

5. **The exact gate stays the authority.** The scoring fold still
   evaluates the prepared `PreparedSearchFilter` set per survivor
   (`search_filter_passes`), so the answer is score-first-identical —
   ids, `f64` score bits and id-ascending tie order — provided the
   pre-filter never under-admits. Under-admission is excluded by
   construction (funnel `Superset` answers, bytecode and gate sharing
   the one comparison and membership implementation) and pinned by
   differential tests across value types (null, int vs float, string,
   list, datetime including named zones, boolean) and seeds.

6. **Engagement is default-on with one measured bound.** Filter-first
   engages whenever the static shape qualifies (single-label node
   index, at least one filter, no identity filter, the binding variable
   unbound in the input row, no pending writes in the view) — with one
   exception: when the funnel serves a concrete id list of `n` ids, the
   path engages only while `n ≤ f* · N` (`N` the O(1) label count),
   because past that fraction scoring the whole label directly is
   cheaper than filtering first. The break-even retained fraction is
   `f* = (c_v + d) / (c_f + c_v + d)` with `c_f` the filter-property
   read plus bytecode evaluation per row, `c_v` the vector-property
   read per row, and `d` the per-row scoring cost at the index's
   dimension. Measured on the reference store (100,000 nodes × 64
   dimensions, serial arm): the f = 1 label pass adds ≈ 31 ns/row over
   the unfiltered scan's ≈ 70 ns/row, so `c_f ≈ 0.44·(c_v + d)` at
   d = 64 — the locked constants `c_f = 32`, `c_v = 8` (in
   multiply-accumulate units) reproduce it, giving `f* ≈ 0.69` at
   d = 64, rising with the dimension (≈ 0.97 at d = 1024). A
   label-stream fallback (an index-less range) always engages: its
   worst case adds one filter-property read per row (the measured
   `c_f/(c_v + d) ≈ 0.44` at d = 64, falling as the dimension rises)
   while any selectivity below 1 wins by up to two orders of magnitude —
   the asymmetry forbids declining it.

7. **Engaging the funnel may build the lazy equality postings.** A
   filter's first equality or `IN` conjunct on a property with no
   declared RANGE index routes to the [ADR-0063](./0063-lazy-string-index-postings.md)
   lazy `prop_pairs` build — an O(label) construction today's
   score-first path never pays, paid once before the engagement bound
   can read the served count, and amortized across every later search
   (and every later `MATCH` seek on the pair). The pair's retained
   bytes sit outside the logical `IndexCharge` buckets (text/range/
   point), as they already do for every `MATCH`-driven build under
   ADR-0063; accounting them is a known follow-up, shared with the
   walk paths, and not widened into this change.

8. **One diagnostic switch, open to a later memory-for-speed mode.**
   `RELATE_VECTOR_FILTER_FIRST` mirrors
   [ADR-0424](./0424-vector-binary-companion.md)'s
   `RELATE_VECTOR_COMPANION`: on by default; `off`, `0`, `false` or
   `no` (case-insensitive) sends every filtered search back to
   score-first; unset, empty and unrecognized values keep the default —
   the escape hatch is a denial, never an opt-in, so an unrecognized
   spelling is not a silent opt-out. It is read per search, is never
   Cypher syntax, and exists so a deployment can switch the path off
   without a downgrade — and as the natural home for a later
   memory-for-speed value (one that also builds postings for the
   index's `WITH` properties, the point 9 option): the parse is a typed
   mode, not a boolean, so that value adds a variant instead of a
   second variable. Tests that must compare the two arms in-process use
   the `test-hooks` label deny-list, never the process-global variable.

9. **Follow-ups, out of scope here.** The binary companion's stage 1
   ([ADR-0424](./0424-vector-binary-companion.md),
   [ADR-0801](./0801-vector-companion-overfetch-default.md)) keeps its
   full-population estimate sweep; gating it by the survivor set is the
   next change. The EXPLAIN/PROFILE marker naming the engaged path
   follows separately (the marker asserts static eligibility; runtime
   engagement is proven by the `test-hooks` engagement counter, the
   [ADR-0879](./0879-parallel-vector-scan.md) precedent). Lazy RANGE
   postings for `WITH` properties stay a measured option: the lazy
   equality postings already cover equality and `IN`, so only a
   range-dominated profile would justify them.

## Consequences

- A filtered vector `SEARCH` over a selective filter costs ~the
  surviving rows: on the reference store (100,000 × 64, serial arm,
  indicative local numbers) the 1%-selectivity equality search drops
  from ≈ 7.1 ms to ≈ 0.2 ms and the 0.1% search from ≈ 8.2 ms to
  ≈ 0.1 ms; the unfiltered search is unchanged.
- An unselective filter served by postings (`n > f* · N`) keeps today's
  score-first cost; an unselective filter over the label stream pays up
  to the measured `c_f/(c_v + d)` (≈ 0.44 at d = 64, falling with the
  dimension) on top.
- `PROFILE` Db Hits differ between the paths (the funnel counts served
  ids as node reads; the pre-filter reads filter properties instead of
  vectors); the vector-scan counters (`value_scan: 1`) are unchanged
  and no new wire key exists.
- Pending writes in the view decline to the overlay-correct score-first
  path, which remains the only path that sees uncommitted state.
- `RELATE_VECTOR_FILTER_FIRST` is also the extension point for a later
  memory-for-speed mode: a future value (alongside `on`/`off`) may ask
  the search to build and hold postings for the index's `WITH`
  properties — trading the retained posting bytes for skipping the
  label pass on range filters. This change ships only `on`/`off`.

## Later references

- [ADR-0894](./0894-filter-first-plan-visibility.md) lands the point 9
  follow-up: EXPLAIN's `filter-first: eligible` detail token (the static
  half of the point 6 gate) and PROFILE's `VectorScanFilterFirst` counter
  (the engagement fact) — the "no new wire key" consequence above
  described this change's own scope, which the follow-up extends.
