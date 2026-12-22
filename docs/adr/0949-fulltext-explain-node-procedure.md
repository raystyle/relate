---
type: adr
area: engine
claim: 1406f38e21ab02d2537d4a8789f163bcbdcc066d
date: 2026-12-19
deciders: Relate maintainers
name: 0949-fulltext-explain-node-procedure
status: accepted
tags:
  - index
  - procedures
  - search
title: "db.index.fulltext.explainNode explains one node's BM25 score by field and term"
REFERENCES:
  - "[[adr/0378-ontology-procedures-preview-gate]]"
  - "[[adr/0379-hybrid-search-combine]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0778-fulltext-inverted-corpus-posting-scans]]"
  - "[[adr/0805-fulltext-phrase-terms-and-query-escaping]]"
  - "[[adr/0897-parallel-and-batched-hybrid-combine]]"
  - "[[adr/0927-fulltext-grouping-parentheses-and-clause-modifiers]]"
  - "[[adr/0930-fulltext-profile-corpus-outcomes-and-build-time]]"
---

# 0949: db.index.fulltext.explainNode explains one node's BM25 score by field and term

## Context

A fulltext `SEARCH` returns one score per hit. With several fields, boosts
and repeated terms, that number does not say which field or term produced
it, and re-querying each field alone loses the clause identities and the
term statistics. Agents and people tuning a ranking need the breakdown of
the score they already received, for the node they already hold.

The ranking pipeline already holds every part of that breakdown: the
compiled query yields one weighted posting cursor per (clause, field), the
BM25 kernel scores each, and the document fold adds fields before applying
the clause boost. No part of it is exposed.

## Decision

1. **A read-only procedure, `db.index.fulltext.explainNode(indexName,
   query, node)`**, in the `db.index.fulltext.*` family beside the query
   procedures. It reads the current graph's corpus (committed state plus the
   caller's uncommitted overlay, the same view `SEARCH` ranks) and never
   scores text supplied by the caller.
2. **One row per matching (clause, field)**, in analyzed clause order then
   index property order. Columns: `clause` (one-based analyzed clause
   ordinal), `field`, `term` (the analyzed term), `tf` (occurrences in this
   node's field), `df` (indexed nodes carrying the term in that field),
   `boost` (the clause multiplier), `fieldScore` (the unboosted BM25
   addend), `contribution` (`fieldScore * boost`) and `score` (the node's
   total, repeated on each row).
3. **`score` is authoritative and bit-identical** to the `SEARCH ... SCORE`
   value for the same index, query and node. It comes from the ranking's own
   compiler, BM25 kernel, document fold and boolean evaluation, never a
   re-derivation. `contribution` values add up to `score` only up to
   floating-point rounding: ranking sums a clause's fields before applying
   its boost, so a sum of boosted parts can round differently.
4. **Supported shapes are a flat optional list of exact terms**: implicit or
   explicit OR, field qualifiers, term boosts. Every other analyzed shape
   (groups, `+`/`-`/`!`, `AND`/`NOT`, multi-term phrases, fuzzy terms,
   wildcards) is an argument error, raised before the node is looked up so a
   non-member cannot mask an unsupported query. A shape is never
   approximated: an explanation either reproduces the ranking or refuses.
5. **A non-hit has no rows**: a null query or node, a node outside the
   index population, or a node none of the terms match all return an empty
   result. A missing index, a non-fulltext index, a relationship index or a
   non-node argument is a typed error.
6. **No preview gate.** Additive procedure names do not gate; the
   `ontology` family gated because it tracks a non-final external spec
   ([ADR-0378](./0378-ontology-procedures-preview-gate.md)). This
   diagnostic has no external anchor, so there is nothing to track.
7. **Memory.** The output rows are retained even for a streaming consumer,
   so their size is charged against the expression allocation budget
   ([ADR-0463](./0463-expression-allocation-budget.md)) before they are
   built; the bound is matching clauses times fields times columns. The
   corpus is resolved through the statement's memo and the graph cache
   ([ADR-0778](./0778-fulltext-inverted-corpus-posting-scans.md)), so a
   cold call pays one corpus build, as a first `SEARCH` does.
8. **Zero cost when unused.** The procedure adds a dispatch arm and one new
   function over the existing corpus and compiler. It adds no state to the
   `SEARCH` scan, the cursors, the merge loop, the corpus layout or the
   registry hot paths.
9. **One match-detail record, shared with highlighting.** Internally each
   row is a per-hit, per-(clause, field, term) match record read at the
   node's ordinal in the posting list. A snippet or highlight feature is
   the intended second consumer: it needs the same record plus the token
   positions that the same posting seek already exposes. That addition is a
   new trailing column or a sibling procedure over the same record, not a
   redesign, which is why the columns are named, not positional.

## Alternatives considered

- **A detail column on `SEARCH ... SCORE`.** Every hit would pay for detail
  most statements never read, and the ranking loop would carry diagnostic
  state. Rejected: it violates zero cost when unused.
- **`EXPLAIN`/`PROFILE` output.** Plan facts are per-operator counters
  ([ADR-0897](./0897-parallel-and-batched-hybrid-combine.md),
  [ADR-0930](./0930-fulltext-profile-corpus-outcomes-and-build-time.md)),
  not per-hit values, and cannot target one node. Rejected.
- **Approximating unsupported shapes** (scoring each clause alone, ignoring
  modifiers). Rejected: a breakdown that disagrees with the ranking is
  worse than none.
- **Explaining non-matches** (zero rows with reasons). Rejected for now: it
  needs a reason vocabulary the engine does not have; empty is unambiguous.

## Consequences

- Additive: one new procedure row in `SHOW PROCEDURES` and on every surface
  that runs Cypher; no existing signature, output, wire shape or flag
  changes, so there is no breaking change.
- Boundary with hybrid search ([ADR-0379](./0379-hybrid-search-combine.md)):
  the procedure explains one fulltext source's score, never a fused score;
  per-source score reporting for hybrid belongs to that feature. It adds no
  PROFILE facts.
- Not covered: relationship indexes, analyzer overrides, rank windows,
  filters, hybrid scores, the shapes rejected above, and explaining
  non-matches. Each would be its own decision.
