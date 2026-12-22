---
type: adr
area: cypher
claim: 5b44a523bc794a0cc3653174cb5cc86e94bccf1a
date: 2026-12-20
deciders: Relate maintainers
name: 0953-hybrid-combine-per-source-score-aliases
status: accepted
tags:
  - executor
  - preview
  - search
title: Hybrid COMBINE sources report their own score through SCORE AS aliases
REFERENCES:
  - "[[adr/0379-hybrid-search-combine]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0678-search-complex-patterns-and-entity-constrained-window]]"
  - "[[adr/0897-parallel-and-batched-hybrid-combine]]"
---

# 0953: Hybrid COMBINE sources report their own score through SCORE AS aliases

## Context

A hybrid `SEARCH ... (COMBINE (...) USING WRRF) SCORE AS fused` exposes one
number per entity, the fused score. A caller who wants to explain a hit
(which index ranked it, how strongly), to drop entities a vector source
scored below a floor, or to calibrate sources against each other cannot read
the vector and full-text scores on the same row. Re-running each source as a
standalone `SEARCH` loses the row identity and costs a second scan.

[ADR-0897](./0897-parallel-and-batched-hybrid-combine.md) rejected "new
syntax exposing per-source scores" and shipped per-source attribution through
`PROFILE` instead. `PROFILE` reports per-source aggregates (candidate counts,
scan counters); it cannot answer a per-row question, so the use cases above
are not served by it. This ADR revisits that one rejection, for the reason
stated, and changes nothing else in the ADR.

## Decision

1. **A weighted source of a `COMBINE` may carry `SCORE AS <alias>`**, written
   after the source specification and before its optional `WEIGHT`. The
   source is an index source or a nested `COMBINE`. The clause is accepted
   only inside a `COMBINE`; a standalone source with `SCORE AS` stays a
   syntax error, and the outer `SCORE AS` keeps its meaning (the fused
   score). The alias reads through the same symbolic-name rule as the outer
   alias. The feature sits behind the existing `hybrid-search` preview gate
   ([ADR-0379](./0379-hybrid-search-combine.md)): the alias is parsed only
   inside the gated `COMBINE`, so the gate detector and the registry row
   need no change.
2. **The alias value is the score the source itself ranked the entity with.**
   For an index source it equals the score of the same index, query and
   window as a standalone `SEARCH`. For a nested `COMBINE` it is that
   combination's fused score, before the enclosing `WEIGHT` is applied. It is
   a FLOAT; a real `0.0` stays `0.0`.
3. **The alias is `null` when the source did not rank the entity**: outside
   the source's own `SKIP`/`LIMIT` window, absent from the index, or the
   source's query evaluating absent. A nested combination's aliases (its own
   and its sources') are `null` for an entity the nested combination's own
   fused `LIMIT` cut, even when a sibling source emits that entity.
4. **Scores are evidence, never an input.** The fused map, the ranks, the
   `WEIGHT`/`CONSTANT` arithmetic, the fused window and the id-ascending
   tie-break are untouched: a statement with aliases returns the same
   entities in the same order with the same fused score bits as the same
   statement without them. An alias is not scaled by `WEIGHT`.
5. **Aliases are ordinary variables of the `SEARCH` clause.** They enter
   scope with the binding and the outer score alias, must be distinct from
   each other and from every other name in scope (the existing "already
   defined" rule), and are exported by `RETURN *` and by a scoped `CALL`
   like the outer alias. An outer `WHERE` conjunct that mentions an alias is
   a post-window filter under [ADR-0678](./0678-search-complex-patterns-and-entity-constrained-window.md)'s split, exactly as for the outer score:
   it filters the already-windowed rows and never backfills from deeper
   source ranks.
6. **Evidence is retained state, charged and bounded.** An aliased source's
   scores are held in one id-keyed column per alias, charged to the workspace
   pool at the fused map's own bucket stride
   ([ADR-0463](./0463-expression-allocation-budget.md)) after each source, and trimmed to the
   entities the fetch emits once its fused window is known. The fetch is
   already the declared breaker that holds the fused map
   ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)); the columns are bounded by the sources' own windows, never by
   graph size, and rows after the fetch stream as before. A statement
   without aliases allocates and charges nothing extra.
7. **No new executor rung, operator or expression compiler.** The columns are
   a by-product of the fusion loop; every surface that already runs a
   `SEARCH` keeps one code path.
8. **The result shape change is additive.** Aliases are ordinary named result
   columns of a statement that did not parse before. No existing statement,
   result column, wire shape, metadata field or `EXPLAIN`/`PROFILE` document
   changes, and no client binding gains a type, so no surface needs new
   plumbing.

## Alternatives considered

- **`PROFILE`-only attribution** ([ADR-0897](./0897-parallel-and-batched-hybrid-combine.md)). Rejected here: aggregate, not per row.
- **One map-valued column** (`SOURCE SCORES AS parts`). Rejected: it allocates
  a map per row, hides the `0.0`-versus-`null` distinction inside a value,
  and addresses sources by position or index name, which a repeated index
  makes ambiguous. Per-source aliases name each occurrence once in the query.
- **Per-entity vectors of `(alias, score)` pairs.** Rejected: one allocation
  per entity and over-reserved capacity cost several times the columns'
  bytes for no gain.
- **Exposing ranks or fusion contributions.** Not requested; the scores are
  what a caller can compare with a standalone `SEARCH`. A later ADR can add
  them beside the scores.

## Consequences

- A caller reads `vectorScore`, `textScore` and the fused score on one row,
  with the same null rule a standalone `SEARCH` implies for a missing hit.
- The cost is proportional to the aliased sources' windows, visible in
  `PROFILE`'s peak working set, and refused with the typed workspace-limit
  error at the pool cap like the fused map.
- The planned parallel source fork of
  [ADR-0897](./0897-parallel-and-batched-hybrid-combine.md) records evidence
  on the coordinator in source order, so serial and parallel results stay
  identical.
- Candidate union without fusion and score calibration remain separate
  decisions.
