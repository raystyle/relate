---
type: adr
area: engine
claim: cadae7602ec2a6f5a0c2fe4f59f040dc07ab3b1f
name: 0780-companion-default-on
status: accepted
tags:
  - perf
  - search
  - values
title: The RaBitQ binary companion is on by default for BINARY-quantized vector indexes
REFERENCES:
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0705-vector-search-packed-matrix]]"
  - "[[adr/0736-vector-stored-precision]]"
---

# 0780: The RaBitQ binary companion is on by default for BINARY-quantized vector indexes

## Context

[ADR-0424](./0424-vector-binary-companion.md) shipped the RaBitQ binary
companion behind a diagnostic switch, `RELATE_VECTOR_COMPANION=on`, and its
decision 7 deferred the next step: "whether to flip the default or add an
index option is then decided." The conditions that deferral named are met:
the recall bar of decision 5 — recall@10 of at least 0.99 at the default
rerank width — holds on real embeddings, every returned score is the exact
`f64` score (the only approximation is which rows a search returns), and
the derived state is a few percent of an `f32` row.

Every vector index stores `vector.quantization.type = 'BINARY'` by the
Neo4j-compatible DDL default, so leaving the companion opt-in left the
measured speed and memory win off the index shape users get by default.

## Decision

1. **On by default.** A BINARY-quantized vector index is served by the
   companion. The exact paths stay the fallbacks it declines to: a
   relationship or multi-label index, an uncommitted-write view, an uncodable
   vector or query, and a non-BINARY index (the packed matrix of
   [ADR-0705](./0705-vector-search-packed-matrix.md), else the `Value` scan).
2. **The switch is a denial.** `RELATE_VECTOR_COMPANION` disables the
   companion for `off`, `0`, `false` or `no` (case-insensitive). Unset,
   empty and every other value keep the default. Read per search, never
   Cypher syntax.
3. **Non-BINARY indexes are unchanged.** `NONE` and `SCALAR` keep the exact
   paths; the default fires only on the quantization type the companion
   codes.
4. **The width never runs below the bar.** The rerank width stays the stored
   `vector.default_search_expansion_factor`, floored at 6 (ADR-0424
   decision 5), so the DDL-default 3.0 cannot drop a default search below the
   measured recall.
5. **The path stays observable.** PROFILE and the `relate.plan/v1` document
   keep naming the serving path: the companion count beside the matrix and
   `Value` scan counts.
6. **Derived, never serialized.** The companion stays a function of the
   stored coordinates and an index-derived seed, rebuilt and refreshed like
   the matrix, outside the logical charge like every derived cache
   (ADR-0705).

## Alternatives considered

- **Keep the companion opt-in.** Rejected: the recall and cost bars are met,
  every returned score is exact, the width is floored at the bar, and the
  matrix already ships default-on.
- **A per-index option instead of the default.** Rejected: every index
  stores BINARY by default, so the option would not change what a default
  index does; the process switch is the one escape hatch and already exists.
- **Default on for every quantization type.** Rejected: the companion codes
  one shape, and SCALAR/NONE have no companion to turn on.

## Consequences

- Default vector SEARCH on a BINARY index becomes approximate in recall and
  exact in score; recall@10 stays at or above 0.99 at the default width, and
  a search that needs the exact scan sets `RELATE_VECTOR_COMPANION=off`.
- The first companion search pays the build (ADR-0424 acceptance); later
  searches refresh the dirty rows incrementally.
- The escape hatch fails toward the default — an unrecognized value keeps the
  companion on — so documentation names the four off spellings.

## Later references

[ADR-0786](./0786-vector-matrix-deleted.md): the packed matrix decision 5 kept
naming is deleted, so the PROFILE group is `{value_scan, companion}` and a
non-BINARY or declined search reports `value_scan`. `RELATE_VECTOR_COMPANION=off`
now selects the exact `Value` scan for every index.

[ADR-0784](./0784-vector-companion-rerank-guarantee.md): the recall@10
figure above is scoped to real embeddings, not a distribution-free promise.
The companion's closing pass is now the standard rerank guarantee (every row
whose upper bound reaches the window is rescored, no cap), the rerank width
bounds stage-1 work rather than recall, and the expansion factor is bounded.

[ADR-0801](./0801-vector-companion-overfetch-default.md): decision 4's floor
is raised from 6 to 24 and the closing pass is deleted. Recall is again set
by the expansion width — approximate and distribution-scoped — so the
"at least 0.99" figure this ADR cites is a real-embedding measurement, not a
guarantee.
