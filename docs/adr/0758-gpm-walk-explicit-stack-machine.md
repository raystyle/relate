---
type: adr
area: engine
claim: 22e4e5182847ca33aee11d8f13271259b870a768
date: 2026-12-02
deciders: Relate maintainers
name: 0758-gpm-walk-explicit-stack-machine
status: accepted
tags:
  - memory
  - pattern-matching
  - wasm
title: The GPM walk is one explicit-stack machine; traversal depth never rides the native stack
REFERENCES:
  - "[[adr/0259-query-execution-stack-provisioning]]"
  - "[[adr/0466-traversal-depth-admission-limit]]"
  - "[[adr/0471-one-var-length-traversal-engine]]"
  - "[[adr/0478-frontier-nfa-qpp-kernel]]"
---

# 0758: The GPM walk is one explicit-stack machine; traversal depth never rides the native stack

## Context

External testing feedback on Relate 1.5.0 (December 2026, porting old
Advent of Code solutions): on the WASM surface, a variable-length
`MATCH` whose endpoint carries a property predicate, or whose endpoint
variable is already bound, aborts with `Maximum call stack size
exceeded` at ~450 hops along a chain graph — 400 succeeds, the same
statements succeed natively, and an unfiltered endpoint folded with
`RETURN max(e.i)` succeeds even at 600 hops. A quantified path pattern
with the same filtered endpoint fails the same way.

Three facts meet there:

- Every variable-length `MATCH` spelling lowers to a quantified element
  and reaches the GPM walk engine whenever the frontier family
  ([ADR-0478](./0478-frontier-nfa-qpp-kernel.md)) declines the answer
  shape — a `count(*)` consumer (path-count: the answer folds the path
  multiset, which pair-dedup cannot serve), a filtered or bound
  endpoint (conjunct / carrying-row), or a consumed path variable
  (path-consumer). Exactly the shapes real queries use; the shapes the
  frontier serves are the ones that keep working.
- The GPM walk was recursive: one activation per pattern element, one
  per hop of a var-length relationship (the postfix `->{m,n}`
  spelling), one per repetition of a quantified group (every bracket
  `*` and QPP group spelling) — with a full body walk nested inside
  every repetition. Measured on the shipped wasm32 build: roughly
  35 KB of frames per repetition, so a 450-hop chain overflows the
  16 MiB WebAssembly stack the build configures (`.cargo/config.toml`;
  the default wasm32 stack is 1 MiB).
- The admission limit ([ADR-0466](./0466-traversal-depth-admission-limit.md))
  caps explicit bounds precisely because the walkers recurse, but it
  exempts unbounded patterns (its premise was the classic walk's 32-hop
  unbounded cap) — and the GPM engine's unbounded ceiling is the live
  relationship count, so an unbounded GPM walk recurses as deep as the
  graph is long. Native surfaces survive on the 64 MiB query worker
  stack ([ADR-0259](./0259-query-execution-stack-provisioning.md));
  wasm32 has no worker thread to provision — the engine runs on the
  host's stack, whatever the embedder gives it.

The shortest engines already solved this shape: the layered BFS walks
are iterative, and the class walk's trail enumeration
(`shortest/class_walk.rs`) is an explicit-stack DFS over hop frames —
the idiom this decision generalizes.

## Decision

1. **The GPM walk engine becomes one explicit-stack machine** — a
   driver loop over a `Vec` of frames: a *Step* frame per element-walk
   activation, a *Rel* frame per var-length hop level (carrying its
   neighbor cursor and hop-undo record), a *Qpp* frame per quantified
   repetition level (carrying its group accumulators, inlined reduces
   and trail truncation marks). The recursive spellings
   (`gpm_walk_elements`, `gpm_rel_dfs`, `gpm_qpp_dfs`) are deleted.
   The native call stack is O(pattern size) — independent of hops,
   repetitions and graph size.
2. **Parity is a contract, pinned by tests.** The machine enumerates
   identically to the walk it replaces: the same sink-call order (row
   order, cap halts, probe answers), the same admission and predicate
   call points, the same PROFILE tallies. Golden order/count pins
   captured from the recursive engine before the rewrite, on a
   branching fixture, over every spelling (bracket var-length, postfix
   quantifier, QPP group, mixed patterns, pre-bound trails, REPEATABLE
   ELEMENTS, `LIMIT` caps), keep the two engines honest.
3. **The shortest route's predicate-filtered trail walk takes the same
   treatment** (`shortest_route/trail_walk.rs` — its depth is the trail
   length, the same failure class), via the class walk's own frame
   idiom.
4. **What stays recursive, deliberately:** the classic walker
   (`pattern_walk::walk_var_length`) and the eval-side pattern walk —
   their depth is bounded by the admission limit's explicit-bound cap
   and the classic walk's 32-hop unbounded ceiling
   ([ADR-0466](./0466-traversal-depth-admission-limit.md)); the
   parser/front-end recursion (its own documented limits). For every
   future walk engine the machine's invariant is the rule: **a per-hop
   or per-repetition recursion in a walk engine is a defect, not a
   style choice.**
5. **Heap, not stack:** the machine's frames hold the same state the
   native stack held, on the heap, bounded by pattern size × active
   depth; each Rel level's neighbor list is node-degree-bounded
   (collected once per level — the base adjacency walk already copies
   hop ids out of its guard before callbacks, so no re-entrancy is
   added). No row is materialized the recursive engine did not already
   clone at its accepted stops.

## Alternatives considered

- **Raise the wasm32 stack (16 → 64 MiB).** Moves the cliff, does not
  remove it: the unbounded ceiling is the rel count, which can exceed
  any budget; and every touched stack page is committed linear memory.
  Rejected.
- **Shrink the recursive frames.** Same cliff-moving at lower gain.
  Rejected.
- **Serve the declined shapes from the frontier family.** The declines
  are semantic, not costs: `count(*)` folds the path multiset, which
  pair-dedup answers differently. Rejected.
- **Fix only the quantified repetition recursion.** The postfix
  spelling recurses per hop instead, and the interleavings (a
  var-length rel inside a QPP body; a rel stop whose continuation
  reaches a quantified group) recurse through the other engines — only
  the one machine covers every interleaving. Rejected.
- **Cap unbounded GPM walks at admission, the ADR-0466 shape.** Would
  change answers for legitimate deep walks (the feedback round runs
  them at 600+ hops natively); the defect is stack dependence, not
  depth. Rejected.

## Consequences

- Unbounded and bounded var-length `MATCH`/QPP walks no longer
  overflow any surface's stack: the 450-hop WASM repro answers; WASM
  is safe to the rel-count cap, and raising the traversal-depth knob
  no longer risks the stack on GPM-served shapes.
- [ADR-0466](./0466-traversal-depth-admission-limit.md)'s small-stack
  caveat narrows to the classic walker and the eval-side pattern
  predicates (its Later-references note says so).
- PROFILE plan args, rungs and decline reasons are unchanged — the
  same operators serve the same shapes; only the frame mechanics
  changed.
- A `MATCH` clause's native stack usage no longer grows with traversal
  depth. The stack-safety tests pin this on the default 2 MiB
  test-thread stack: a chain walk the recursive engine could not run
  even on the 64 MiB worker stack answers there.
- One `Vec<Frame>` per walk (empty until the first frame) and one
  degree-bounded neighbor list per active hop level are the machine's
  whole allocation footprint beyond what the recursive walk allocated.
