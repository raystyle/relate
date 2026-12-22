---
type: adr
area: engine
claim: 6dc8ba40ecbe8d10d8eccc5690781067c30c6aaf
date: 2026-12-04
deciders: Relate maintainers
name: 0784-vector-companion-rerank-guarantee
status: accepted
tags:
  - perf
  - search
  - correctness
  - values
title: The vector companion's rerank is sound up to its stated error bound, and its recall contract is distribution-scoped
REFERENCES:
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0780-companion-default-on]]"
---

# 0784: The vector companion's rerank is sound up to its stated error bound

## Context

[ADR-0780](./0780-companion-default-on.md) made the RaBitQ binary companion
([ADR-0424](./0424-vector-binary-companion.md)) the default for a
BINARY-quantized vector index, citing "recall@10 of at least 0.99 at the
default rerank width". That figure was measured on Cohere Embed v3 real
embeddings; [ADR-0424](./0424-vector-binary-companion.md) decision 5 records
0.45-0.79 recall@10 on random 100,000 x 384 vectors. Read as a
distribution-free promise, the claim was wrong, and the mechanism behind the
gap was a cap.

The closing pass reranked at most one rerank width of the rows whose
estimate's upper bound reached the exact window — the ones with the highest
upper bound. When more rows reached the bar, the rest were dropped, and a
dropped row can be a true neighbour: the estimate's error, not the bound,
decided the answer. The parity tests never saw it because they ran a rerank
width at or above the population, where every row is reranked.

Two more defects sat beside it. The scan retained a 16-byte `Estimate` for
every coded row for the whole search (16 MB at 1,000,000 vectors, per
concurrent search, uncharged — an ADR-0555 violation). The estimator narrowed
`f64` norms and products to the `f32` scalars without a range check, so a
finite vector at `1e38` became an `inf` norm and a `NaN` estimate, and a
nonzero query whose squared norm underflowed `f64` became a zero cosine
denominator; either `NaN` silently disabled the bound comparisons. And the
stored `vector.default_search_expansion_factor` had a floor but no ceiling:
`1e308` saturated the rerank width to `usize::MAX`, turning every search into
a full exact rerank.

## Decision

1. **The closing pass is the standard RaBitQ rerank guarantee, not a cap.**
   After the estimated window is reranked exactly, every remaining row whose
   estimate's upper bound (`rank + err`) reaches the exact window's bar is
   rescored, re-reading the bar after each exact score. A row skipped earlier
   cannot belong later because the bar only rises as better exact rows enter,
   so the pass is a superset of the exact top-k whenever `err` bounds the
   estimate's true error. When the window cannot separate the top-k the pass
   reranks the population — the exact scan — rather than silently dropping
   neighbours.
2. **No per-row estimate is retained, and the loops poll cancellation.** The
   closing pass recomputes `estimate()` per row: one extra popcount pass;
   memory remains the window and the stage-2 survivor id set — the uncodable
   carriers are tested against the companion's own `exact` set, never copied
   per search (ADR-0555). Both O(population) loops poll the statement's
   cancellation token every 1024 rows, so a cancelled statement stops at a
   chunk boundary instead of finishing a full population scan (ADR-0111).
   The exact work is one score per qualifying row, each row visited once, so
   it never exceeds the exact `Value` sweep's population rescan: the pass
   degrades to that scan rather than silently missing rows.
3. **A separated window skips the pass.** A non-survivor's estimate rank is at
   most the window's worst retained rank, so its upper bound is at most that
   rank plus the largest error seen. When that sum stays below the exact bar,
   no non-survivor can reach the window and the extra pass is skipped with the
   guarantee intact. The bound uses the largest error seen, so it separates a
   minority of default-width searches on real embeddings (8 of 60 measured)
   and most wider ones (40 of 60 at width 48); on unstructured data it fails
   and the pass runs.
4. **Recall is distribution-scoped, and the id set carries the guarantee.**
   Every returned score is exact, always. The returned id set is the exact
   top-k whenever the estimator's error stays inside its stated bound; the
   bound is validated across dimensions (1-64 including non-multiples of 64,
   128, 384, 1024) and across isotropic, anisotropic and clustered
   distributions, at a violation rate of at most 0.2% of (row, query) pairs.
   The default rerank width stays the stored factor floored at 6
   ([ADR-0424](./0424-vector-binary-companion.md) decision 5): with a sound
   closing pass the width bounds the stage-1 pruning work, not recall.
   Measured recall@10 on Cohere Embed v3 (100,000 x 1024) was 1.0 at every
   tested width (6, 12, 24, 48).
5. **The expansion factor is bounded and typed.** `vector.default_search_expansion_factor`
   must be finite, positive and at most 1000; an out-of-domain value is the
   typed DDL rejection `NumberOutOfRange`, never a silent clamp. The rerank
   width is additionally clamped to the coded population, so the saturating
   `f64 as usize` cast can never allocate past the row count. A stored value
   an older build admitted is catalog drift and fails the stored read loudly.
6. **Out-of-range values decline to the exact kernel.** A row whose `f64`
   norm or product does not fit the `f32` scalar, or a nonzero query whose
   squared norm underflows `f64`, is uncodable and scored exactly; a
   non-finite estimate is treated as "could belong", never dropped by a
   `NaN` comparison.
7. **The off switch is unchanged.** `RELATE_VECTOR_COMPANION=off` (or `0`,
   `false`, `no`) sends every index back to the exact paths
   ([ADR-0780](./0780-companion-default-on.md)).

## Measured

The companion's pipeline over synthetic corpora (isotropic Gaussian,
anisotropic, and clustered) and real Cohere Embed v3 embeddings, `LIMIT 10`,
recall@10 against the exact cosine top-10. `sound` is this decision's pass;
`capped` is the replaced pass, measured through the same quantizer, estimator,
window, rerank width, rank bar and cosine score chain (`relate-executor`'s
ignored `vector_rabitq_sweep_tests`).

| corpus | dim | n | width | capped recall@10 | sound recall@10 | sound reranks |
| --- | --- | --- | --- | --- | --- | --- |
| iso | 384 | 100,000 | 6 | 0.58 | 1.000 | 32,362 |
| iso | 1024 | 100,000 | 6 | 0.48 | 1.000 | 34,557 |
| clustered | 384 | 100,000 | 6 | 0.00 | 1.000 | 4,940 |
| clustered | 1024 | 100,000 | 6 | 0.00 | 1.000 | 4,940 |
| aniso | 1024 | 100,000 | 6 | 0.78 | 1.000 | 6,834 |
| clustered | 2 | 1,000 | 6 | 0.81 | 1.000 | 252 |
| cohere | 1024 | 100,000 | 6 | 1.000 | 1.000 | 240 |
| cohere | 1024 | 100,000 | 12 | 1.000 | 1.000 | 188 |
| cohere | 1024 | 100,000 | 24 | 1.000 | 1.000 | 112 |
| cohere | 1024 | 100,000 | 48 | 1.000 | 1.000 | 41 |

On real embeddings the two passes agree, but the sound one rescored the rows
the cap could not: the number of rows reaching the bar is heavy-tailed across
queries, and the cap's average is the average of `min(passers, width)` —
49-76 rows against the sound pass's 41-240. On unstructured and clustered
data the cap dropped true neighbours — down to zero recall on the clustered
100,000-row corpora — and the sound pass rescored them all: the exact scan's
work, and the price of returning the exact top-k.

The clock on Cohere r100k x 1024 (60 held-out queries, in-memory kernel
harness — estimate pass, exact rescoring, no engine overhead). The machine is
shared, so absolute times vary between runs; the stable facts are the rerank
counts and that the added work is one extra popcount sweep.

| width | capped ms | sound ms | sound reranks | searches skipping the pass |
| --- | --- | --- | --- | --- |
| 6 | 2.14 | 3.54 | 240 | 8 of 60 |
| 12 | 2.13 | 3.35 | 188 | 11 of 60 |
| 24 | 2.17 | 3.07 | 112 | 19 of 60 |
| 48 | 2.25 | 2.45 | 41 | 40 of 60 |

The ratio (1.66x at width 6) overstates the engine regression because this
baseline is only the estimate pass: the added work is one extra popcount sweep
(about 1.7 ms here at 100,000 x 1024, scaling with the coded rows — roughly
17 ms at 1,000,000 x 1024, where ADR-0424 measured 70-78 ms p50, about 1.25x)
plus the exact scores of the rows the cap dropped. The separation skip removes
the sweep outright on well-separated searches; at width 6 the global maximum
error is too loose to separate most of them, at width 48 it separates two
thirds.

## Alternatives considered

- **Keep the cap and drop the guarantee.** Rejected: the cap returned 0.58
  and 0.00 recall on plausible corpora while the documentation promised
  0.99, and every returned row still carried an exact score, so the silent
  loss was invisible to a caller.
- **Retain per-row upper bounds.** Rejected: 16 B per coded row for the whole
  search is the ADR-0555 violation this change removes; recomputing the
  estimate is one cheap popcount pass.
- **Raise the default width.** Rejected: the width cannot repair an unbounded
  closing policy — the drop is caused by more rows reaching the bar than the
  width, so a larger width only moves the cliff.
- **Document the distribution scope alone.** Rejected: docs do not stop a
  search from returning the wrong neighbours.

## Consequences

- On real embeddings the companion pays one extra popcount sweep (about 1.3x
  of the ADR-0424 p50 at 1,000,000), removed outright when the window
  separates; on unstructured or adversarial data a search reranks more rows
  and its cost grows toward the exact scan. The guarantee is bought with work
  proportional to the rows the bound cannot exclude.
- Recall is no longer silently distribution-dependent: a caller either gets
  the exact top-k (up to the stated bound) or pays for the exact scan.
- An outsized expansion factor can no longer turn every search into an
  unbounded rerank or saturate the width.

## Later references

[ADR-0801](./0801-vector-companion-overfetch-default.md): decision 1's
closing pass is deleted. The default scan is the overfetch window and its
exact rerank, nothing after; recall is approximate and distribution-scoped,
set by the expansion factor (floored at 24), and the returned ids are no
longer the exact top-k up to the estimator bound. The expansion-factor
bound of decision 5 stands.
