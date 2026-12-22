---
type: adr
area: engine
claim: 215c0c49b098e1742de54bc39dd620eb9014e726
date: 2026-12-06
deciders: Relate maintainers
name: 0801-vector-companion-overfetch-default
status: accepted
tags:
  - perf
  - search
  - values
title: The vector companion defaults to overfetch plus exact rerank, and its recall is approximate and distribution-dependent
REFERENCES:
  - "[[adr/0256-vector-search-flat-scan-rewrite]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0780-companion-default-on]]"
  - "[[adr/0784-vector-companion-rerank-guarantee]]"
---

# 0801: The vector companion defaults to overfetch plus exact rerank

## Context

[ADR-0784](./0784-vector-companion-rerank-guarantee.md) made the RaBitQ
binary companion's returned id set the exact top-k up to the estimator's
stated error. After the estimated window was reranked exactly, a closing
pass swept every coded row again and exactly rescored each one whose
estimate's upper bound reached the exact window's bar.

That guarantee was not asked for, and it costs a second popcount sweep over
the population on most searches. Profiling the real-Cohere pipeline puts the
closing pass at about half the companion's time, and the window-separation
skip that avoids it fires on roughly a quarter of queries. The same-machine
A/B of the change that added it measured companion p50 at 1,000,000 x 1024
rising from 49.2 to 87 ms (1.77x), and 1.72x at 100,000 x 1024, for a recall
gain from 0.9962 to 1.0. Exact rescoring was about 3% of the pipeline; the
sweep was the rest.

The standard approximate-vector-search design is cheaper and simpler:
compare every row cheaply, rerank exactly only the overfetch window, and
stop. Recall is then a function of the overfetch factor, which a user can
raise. Degenerate data — isotropic noise, or clusters whose members are
indistinguishable at the quantizer's resolution — still loses recall, and
it is not a goal.

## Decision

1. **The default scan is the overfetch window and its exact rerank, nothing
   after.** Stage 1 estimates every coded row and keeps the best
   `expansion x limit` by estimate; stage 2 rescores those survivors, and
   every carrier the companion could not code, with the exact kernel. No
   pass rescoring rows outside that window exists. Every returned score is
   exact; the returned ids are approximate.
2. **The expansion factor is the recall knob, floored at 24.** The stored
   `vector.default_search_expansion_factor` keeps its semantics (a finite
   positive value at most 1000, floored before use); the floor rises from 6
   to 24, the smallest factor the measured rule admits at both measured
   sizes (mean recall at least 0.999 and per-query minimum at least 0.95 at
   `LIMIT` 10 and 20 on real embeddings). The 100,000-row table admits 16,
   but 1,000,000 rows does not, and the floor takes the larger size. A user
   who needs more recall raises the factor; the search's cost grows with the
   width of the exact rerank.
3. **Recall is distribution-dependent and documented as such.** On real
   Cohere Embed v3 embeddings the floor reaches recall@10 and recall@20 of
   1.000 / 1.000 at 100,000 x 1024 and 1.000 / 0.9997 at 1,000,000 x 1024,
   with every per-query minimum at least 0.95. On unstructured or
   degenerate corpora recall is materially lower and no factor tested
   restores it; [ADR-0780](./0780-companion-default-on.md)'s "at least 0.99"
   was never a distribution-free promise.
4. **The closing pass is deleted, not retained as an option.** Its helpers
   (the estimator's rank bar, the upper bound, the separation rule) go with
   it. Stage 1 still polls the statement's cancellation token every 1024
   rows, and stage 2 scores a bounded window, so no O(population) exact
   rescoring loop remains.
5. **PROFILE is unchanged.** The served path is still `companion` or
   `value_scan`; the id set's exactness is a property of the index's factor,
   not of the plan.

## Measured

Recall against the exact cosine top-k on the first 200 held-out Cohere
Embed v3 queries, 100,000 x 1024, full default pipeline (mean over queries /
worst single query):

| factor | recall@10 mean | recall@10 min | recall@20 mean | recall@20 min |
| --- | --- | --- | --- | --- |
| 6 | 0.988 | 0.800 | 0.994 | 0.850 |
| 8 | 0.994 | 0.900 | 0.997 | 0.850 |
| 10 | 0.999 | 0.900 | 0.999 | 0.950 |
| 12 | 0.999 | 0.900 | 1.000 | 0.950 |
| 16 | 1.000 | 1.000 | 1.000 | 0.950 |
| 24 | 1.000 | 1.000 | 1.000 | 1.000 |

The first 30 queries of the same set give 1.000 mean and minimum for
factors 10 and 12; the wider 200-query set exposes one query at 0.90
recall@10 below factor 16.

The 100,000-row table does not decide the floor by itself: at 1,000,000 x
1024 the same 200-query protocol misses the per-query minimum at 16. Mean /
worst query / queries with a miss:

| factor | size | recall@10 | recall@20 |
| --- | --- | --- | --- |
| 16 | 1,000,000 x 1024 | 0.9985 / 0.90 / 3 | 0.9978 / 0.90 / 8 |
| 24 | 1,000,000 x 1024 | 1.000 / 1.00 / 0 | 0.9997 / 0.95 / 1 |
| 16 | 100,000 x 1024 | 1.000 / 1.00 / 0 | 0.9997 / 0.95 / 1 |
| 24 | 100,000 x 1024 | 1.000 / 1.00 / 0 | 1.000 / 1.00 / 0 |

Factor 16 passes at 100,000 rows and fails at 1,000,000; 24 passes at both,
so the 1,000,000-row data decides the floor. The latency is the same at
both floors — on the same VM, the closing pass at factor 16 measured 0.38x
the new scan's p50 at 1,000,000 (122.7 -> 46.4 ms) and 0.41x at 100,000,
and the new scan's p50 is identical at factors 16 and 24: the wider exact
rerank costs nothing measurable.

On degenerate corpora the same scan loses recall and a larger factor only
partly recovers it (100,000 rows, `LIMIT` 10): 384- and 1024-dimensional
clustered data scored 0.000 recall@10 at factors 6, 12 and 24 and 0.400 and
0.600 at factor 48; uniform random 1024-dimensional data scored 0.380 at
factor 6, 0.640 at 24 and 0.780 at 48. Real embeddings have neighbour
structure; these shapes do not, and the docs state the difference.

Cost. In-memory kernel harness, 100,000 x 1024: the stage-1 estimate pass is
about 1.6 ms per search at every factor, and the closing pass added about
1.3-2.6 ms. On the real engine path (100,000 x 1024, `LIMIT` 20, same VM,
same store, 200 queries) the default scan measures p50 1.74 ms and p95
1.82 ms against the closing pass's 4.83 ms p50 and 5.62 ms p95 (2.8x), with
recall@20 0.9997 against 1.0; the exact `Value` scan is 48.6 ms p50. The
wider exact rerank at the floor (240 rows at `LIMIT` 10) costs about 0.08 ms
at the measured 0.32 us per row.

## Alternatives considered

- **Keep ADR-0784's sound closing pass as the default.** Rejected: it is
  about half the companion's time on real embeddings, the guarantee was not
  requested, and the design departs from the standard overfetch-and-rerank
  scan.
- **Keep the closing pass as an opt-in index option.** Rejected: it adds a
  public index-config surface for a guarantee the product does not need, and
  it keeps a second O(population) rescoring path alive for degenerate data
  that is explicitly out of scope.
- **A fused candidate-list sweep.** Rejected: it optimizes a pass this
  decision deletes.

## Consequences

- Companion p50 returns to the overfetch order: 1.74 ms against the closing
  pass's 4.83 ms at 100,000 x 1024 (`LIMIT` 20), and the same-VM A/B's 1.77x
  at 1,000,000 x 1024 is recovered, less the floor's wider exact rerank.
- The returned id set is no longer exact up to an estimator bound. The
  recall contract is the factor's measured table, and documentation says so.
  A caller who needs the exact answer sets `RELATE_VECTOR_COMPANION=off` or
  raises the factor.
- The closing pass's cancellation poll and its second population sweep are
  gone; the remaining O(population) stage-1 loop polls cancellation every
  1024 rows.
