---
type: adr
area: engine
claim: 46e1be4fd5ce003bdeaed322ef6718824fd3a85a
date: 2026-12-04
deciders: Relate maintainers
name: 0778-fulltext-inverted-corpus-posting-scans
status: accepted
tags:
  - executor
  - index
  - perf
  - search
title: The fulltext corpus becomes an inverted index — scans read posting lists, not documents
REFERENCES:
  - "[[adr/0256-vector-search-flat-scan-rewrite]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0578-fulltext-fuzzy-and-boost]]"
  - "[[adr/0583-fulltext-accent-folding-and-wildcards]]"
  - "[[adr/0636-fulltext-index-analyzer-both-sides]]"
  - "[[adr/0654-profile-expression-memo-counters-and-bytes]]"
  - "[[adr/0657-executor-memo-budget-open-setting]]"
  - "[[adr/0672-fulltext-cjk-tokenization-and-strict-query-syntax]]"
  - "[[adr/0678-search-complex-patterns-and-entity-constrained-window]]"
  - "[[adr/0705-vector-search-packed-matrix]]"
  - "[[adr/0714-fulltext-search-where-is-the-match-filter]]"
---

# 0778: The fulltext corpus becomes an inverted index — scans read posting lists, not documents

## Context

The fulltext corpus — one index's tokenized documents and per-field BM25
statistics, built once per `(index, analyzer)` and memoized behind the
byte-bounded corpus memo — is a *forward* index: each document carries its
fields' token vectors, the statistics carry each field's document
frequency, and no term → documents map exists anywhere. Every scan the
`SEARCH` clause and the `db.index.fulltext.query*` procedures run walks the
whole population and scores each document against each parsed clause, so a
scan costs `O(population)` whatever the term's selectivity: a term no
document holds is scored against every document, exactly like a term every
document holds. Measured on the reporting store (#1271): ~0.62 µs per
indexed node for both, ~4.5× a full label scan at 300k documents, and
linear at 10k/100k/300k. The reference search page never disclosed a
full-population visit for full-text (it does for exact vector search,
[ADR-0256](./0256-vector-search-flat-scan-rewrite.md)'s own decision), and
an inverted structure makes the visit unnecessary: document frequency is
knowable per term in advance, so the posting list prunes *before* scoring.

## Decision

1. **The corpus carries posting lists.** Per `(field, term)`: the
   documents carrying the term, ascending, each with its term frequency in
   that field. Document frequency is the list's length — the `df` table is
   subsumed, not duplicated. Each field's lengths (BM25 `dl`) sit in a
   column parallel to the documents. The corpus keeps the index's property
   list in definition order with its statistics parallel to it; the
   per-document token vectors are gone, and the postings' keys are the
   only retained term texts.
2. **A scan reads posting lists, not documents.** Each clause resolves
   through its lists — an exact term one lookup; a fuzzy term the existing
   bounded vocabulary expansion ([ADR-0578](./0578-fulltext-fuzzy-and-boost.md)),
   each alternative its own list; a wildcard
   ([ADR-0583](./0583-fulltext-accent-folding-and-wildcards.md)) the union
   of the matching terms' lists — the boolean sets combine (must-intersect
   minus must-not, should admitted when no must), and only the surviving
   documents score. The score sums the same addends in the same order the
   per-document walk produced (fields in property order, alternatives in
   resolution order), so every score is bit-identical to the walk's. The
   per-clause match set is one input-proportional transient
   ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)'s
   breaker class): its allocation is checked against the statement's
   per-allocation cap ([ADR-0463](./0463-expression-allocation-budget.md)'s
   exact, stateless form) before it exists, counted from the posting
   entries the clause addresses — and the sets retained together for the
   combine are checked cumulatively as they build, so a refusal's
   overshoot is at most one clause's set (the memo freeze's own bound).
3. **The memo and its meters are unchanged.** The retained estimate now
   covers posting entries and length columns instead of token text, and
   the same settle/evict protocol bounds the retained set
   ([ADR-0463](./0463-expression-allocation-budget.md),
   [ADR-0654](./0654-profile-expression-memo-counters-and-bytes.md),
   [ADR-0657](./0657-executor-memo-budget-open-setting.md)).
4. **The inner-WHERE gate becomes the twin's lazy gate**
   ([ADR-0705](./0705-vector-search-packed-matrix.md)): a row the window
   would not keep never reads its properties, as the vector scan already
   gates. Placement is otherwise
   [ADR-0678](./0678-search-complex-patterns-and-entity-constrained-window.md)'s.
5. **Nothing else moves.** Parser, analyzers, index resolution, both call
   paths, the window and growth loop, and the calibrated scoring of
   [ADR-0578](./0578-fulltext-fuzzy-and-boost.md),
   [ADR-0583](./0583-fulltext-accent-folding-and-wildcards.md),
   [ADR-0636](./0636-fulltext-index-analyzer-both-sides.md),
   [ADR-0672](./0672-fulltext-cjk-tokenization-and-strict-query-syntax.md)
   and [ADR-0714](./0714-fulltext-search-where-is-the-match-filter.md)
   keep their contracts — this is a data-structure change inside the one
   scan, not a new operator or rung: no planner surface, no predicate
   compiler, the general evaluator untouched.

Cost after, scan-scoped: an absent term answers after one lookup per
field; a term `df = k` costs its posting list's merge and `k` scores; a
term every document holds still scores the population, through one sort
and a fold instead of a per-document token compare. The corpus build —
one tokenizing pass over the index population per statement, as it
always was — is unchanged, and now dominates every first-scan cost:
measured on the reporting store (#1271, 300k documents), the single-shot
query drops ~30% while the per-extra-row scan a growth round, a COMBINE
source or a driving `UNWIND` pays drops from ~6% of a full scan per row
to a constant — the scan cost is what a cross-statement corpus cache
(the packed-matrix follow-up below) would multiply into every query.

## Alternatives considered

- **Keep the forward corpus, add per-document term sets.** The per-document
  membership check becomes O(1), but the scan still visits every document —
  the absent-term case stays `O(population)`. Rejected: it optimizes the
  inner loop of the wrong loop.
- **Memoize scan results per query text.** Repeat queries answer from
  cache, but the first scan of any term still pays the full walk, retained
  memory grows with distinct queries, and write-heavy graphs invalidate it.
  Rejected.
- **Do nothing and document the full visit, as vector search does.** Honest
  — but the vector scan's visit is intrinsic (exact top-k must score every
  vector, and no ANN structure earned its keep at the embedded scale,
  [ADR-0256](./0256-vector-search-flat-scan-rewrite.md)), while the
  fulltext visit was an implementation artifact, and screening-scale
  corpora (#1271's 809k names) make it the bottleneck of hybrid search.
  Rejected.

## Consequences

- Corpus retained memory changes shape: per-document token text becomes
  per-`(field, term)` keys plus fixed-size entries — smaller for
  shared-vocabulary text, roughly equal for all-distinct-token corpora —
  and the memo's byte ceiling governs it exactly as before.
- The per-document walk survives as a test-only oracle: a differential
  suite runs both paths over seeded corpora and pins identical ids, order
  and bit-identical scores; a work-count pin (an absent term scores 0
  documents, a `df = k` term exactly `k`) proves the selectivity the
  report measured is gone, without wall-clock in CI.
- The corpus build remains one tokenizing pass per statement — the
  dominant cost of a one-shot query, unchanged here. The follow-up this
  ADR enables: a cross-statement, graph-level corpus cache with
  write-dirt invalidation (the packed-matrix pattern,
  [ADR-0705](./0705-vector-search-packed-matrix.md)), so the first query
  builds and the rest scan — its own decision, not this one's.
- PROFILE plan shapes are unchanged; the memo-bytes rows reflect the new
  estimate.

## Later references

- [ADR-0781](./0781-fulltext-corpus-graph-cache.md) moves the inverted corpus
  into graph-level lazy slots shared across statements with selective
  write-dirt invalidation, keeping the per-statement memo as the fallback for
  uncommitted overlays and declined snapshots.
- [ADR-0805](./0805-fulltext-phrase-terms-and-query-escaping.md) extends each
  term's posting list to `TermPostings` with a packed flat `positions: Vec<u32>`
  array and 8-byte `Posting { doc, pos_end }` to evaluate exact phrase terms
  directly over the inverted corpus.
