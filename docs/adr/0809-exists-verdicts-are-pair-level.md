---
type: adr
area: engine
claim: aadc689b92d5e6171d5e0f69ca5fc6589b9610bd
date: 2026-12-07
deciders: Relate maintainers
name: 0809-exists-verdicts-are-pair-level
status: accepted
tags:
  - executor
  - pattern-matching
  - perf
  - semantics
title: Existence verdicts are pair-level — the frontier arm serves [NOT] EXISTS over unbounded patterns, streaming on fail-through
REFERENCES:
  - "[[adr/0471-one-var-length-traversal-engine]]"
  - "[[adr/0473-contracted-traversal-kernels]]"
  - "[[adr/0475-gpm-early-conjuncts-and-riders]]"
  - "[[adr/0478-frontier-nfa-qpp-kernel]]"
  - "[[adr/0516-frontier-rearrival-budget-fallthrough]]"
  - "[[adr/0519-diagnostic-pattern-engine-switch]]"
  - "[[adr/0536-frontier-nfa-regular-pattern-space]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0626-the-reader-driven-pattern-position-probe]]"
  - "[[adr/0753-frontier-multi-source-bit-parallel-bfs]]"
  - "[[adr/0770-zero-row-ms-bfs-popcount-distinct-fold]]"
---

# 0809: Existence verdicts are pair-level — the frontier arm serves [NOT] EXISTS over unbounded patterns, streaming on fail-through

## Context

An `[NOT] EXISTS { … }` body over an unbounded path pattern — every
var-length spelling of [ADR-0471](./0471-one-var-length-traversal-engine.md):
`->+`, `-+`, `*`/`{1,}` — asks a reachability question: does any (node,
state) pair the pattern admits reach an accepting state inside the hop
window? The frontier family ([ADR-0478](./0478-frontier-nfa-qpp-kernel.md),
widened by [ADR-0536](./0536-frontier-nfa-regular-pattern-space.md)) answers
exactly that, level-synchronously and bounded by distinct pairs — the same
pair-level fact the count consumers already fold
([ADR-0770](./0770-zero-row-ms-bfs-popcount-distinct-fold.md)). But the
exists arm's admission declined four everyday shapes — a `WHERE` conjunct
reading two variables, the self-target `(s)-[:R*]->(s)`, a sole quantified
group `((x)-[:R]->(y))+`, a body closed by a trailing `RETURN` — and every
decline landed in the subquery engine's fold over the nested clauses, which
materializes the body's trail set before deciding non-emptiness. On
branching cyclic graphs that trail walk
([ADR-0475](./0475-gpm-early-conjuncts-and-riders.md) over
[ADR-0473](./0473-contracted-traversal-kernels.md)'s substrate) never
returns: rel-distinct trails grow exponentially in distinct nodes, so a
false verdict or a long witness hangs the statement instead of answering it.

## Decision

1. **Existence is a pair-level fact.** An `Exists` consumer's frontier run
   answers on (node, state) pair reachability. Over an unguarded spine
   whose hop floor is at most one — except the self-target over an
   undirected hop — an in-bounds accepting arrival is a witness outright:
   the walk an arrival's chain realizes then always contains an
   in-window rel-distinct trail (an open walk a simple path, a directed
   closed walk a simple directed cycle, and a `0` floor's zero-length
   arrival the empty trail itself). The exception is soundness, not
   policy: an undirected self-target's shortest closed walk can be the
   out-and-back `s -r- u -r- s`, which reuses `r` and contains no closed
   trail at all — an acyclic store answers false where the pair arrival
   says true — so that one shape keeps the re-arrival rule's per-arrival
   proofs and their work budget
   ([ADR-0516](./0516-frontier-rearrival-budget-fallthrough.md)) beside
   the row consumers'. Floors of two or more hops and guarded spines keep
   the per-arrival proofs for the same reason: pair arrivals exist whose
   every realizing trail falls below the floor (a two-node
   two-relationship digraph), and a guard pins positions a contained
   trail reassigns. The batched multi-lane arm of
   [ADR-0753](./0753-frontier-multi-source-bit-parallel-bfs.md) answers
   pure pair reachability, so it serves the outright-admitting contracts
   only — never a rule-governed run.
2. **The exists arm's admission widens to the shapes its declines routed
   away** — the `Exists` consumer alone; row consumers keep their own
   vocabulary:
   - Pair-level conjuncts: the two boundary variables read together, or a
     boundary variable beside an outer name the pattern never binds,
     evaluated per (seed, endpoint) pair on the entering row plus the
     boundary bindings, through the general evaluator. A conjunct naming
     anything a non-boundary element binds — interior node, relationship,
     group list, path — still declines: only a witness trail carries that
     binding.
   - The self-target: one variable spanning exactly the two boundary
     slots, answered as "the seed re-reached itself" — the pinned-binding
     decline lifted for that shape alone.
   - The sole quantified group and the attach form: the boundary read
     from the group's own first/last node patterns; a verdict never reads
     the group lists, and the top-level boundary read other surfaces
     share is untouched.
   - A body of one plain `MATCH`, closed or not by a trailing `RETURN`
     that decides nothing about non-emptiness: no aggregation (an
     aggregate's identity row over empty input is a different existence
     answer), no grouping, paging or order keys, and every projection
     item an evaluation that cannot raise over pattern-bound names.
3. **Fail-through streams.** A `WHERE`-bearing body, a multi-pattern body,
   and every run-time decline (the table-allocation ceiling among them)
   fall through to the depth-first seek — a streaming first-row consumer
   with the early-exit rider — never the materializing fold
   ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)); the
   body's rows are never accumulated for a verdict. A decoded sole
   pattern without a `WHERE` still tries the pattern-position probe
   ([ADR-0626](./0626-the-reader-driven-pattern-position-probe.md)) first.
   The batched multi-lane arm of
   [ADR-0753](./0753-frontier-multi-source-bit-parallel-bfs.md) declines
   sub-contracts carrying pair conjuncts — its per-seed verdict never
   consults them; the per-seed arm's arrival check evaluates them.
4. **No answer changes anywhere.** Verdicts stay identical to the walk's
   on every shape (parity legs hold with the frontier family stood down),
   the dialect is unchanged, and `RELATE_PATTERN_ENGINE=walk` stays
   diagnostic ([ADR-0519](./0519-diagnostic-pattern-engine-switch.md)).

## Alternatives considered

- **A new existential operator, or routing existence through
  `SemiMasker`** — rejected. Composable row operators communicate
  bindings, so any composition of them — `SemiMasker` over an `Expand`
  family included — enumerates trail space to answer a question whose
  answer set is the accepting pair set. The frontier arm already is the
  node-bounded short-circuiting evaluation; the hang was its decline
  path, not a missing engine. No rung is added or retired: the widening
  deletes the declines that routed these shapes to the materializing
  fold, and the walker remains the general fallback.
- **Generalize the whole regular-pattern space first** — interior
  predicates, adjacent-region merge, a `count { … }` policy, general
  multi-clause bodies — deferred: each carries its own soundness
  boundary, and the bar here is the unbounded spellings.
- **Refuse the shape loudly instead** — rejected: the dialect carries
  these bodies, the verdict is computable in pair-bounded time, and an
  authored refusal over a computable answer is a wrong answer.

## Consequences

- True verdicts halt at the first witness; false verdicts terminate at
  the pair-BFS fixpoint; time and memory stay bounded by distinct (node,
  state) pairs, and a verdict never materializes the body's rows.
- The batched arm's admission narrows with the widening; the
  Later-references note on
  [ADR-0753](./0753-frontier-multi-source-bit-parallel-bfs.md) records
  it.
- `PROFILE` cannot yet observe which arm serves a nested `EXISTS` body
  (the nested-body observability gap); tests pin the arm through
  kernel-engagement counters.
