---
type: adr
area: engine
claim: 2af985a52b203b54e25ab43f8732068da0a89fe3
date: 2026-12-17
deciders: Relate maintainers
name: 0938-fulltext-position-overflow-is-a-capacity-refusal
status: accepted
tags:
  - errors
  - executor
  - index
  - search
title: A fulltext field past u32::MAX token positions is a typed capacity refusal, not a panic
REFERENCES:
  - "[[adr/0805-fulltext-phrase-terms-and-query-escaping]]"
---

# 0938: A fulltext field past u32::MAX token positions is a typed capacity refusal, not a panic

## Context

[ADR-0805](./0805-fulltext-phrase-terms-and-query-escaping.md) stores a
`u32` position per token so phrase terms can be matched exactly. The
analysis narrowed token indexes and element offsets to `u32` with an
assertion, so a single field whose tokens (every element of a list value,
the inter-element gaps included) reached past `u32::MAX` positions aborted
the index build with a panic. The case is pathological, but a panic in a
query path is the wrong failure class for a bound the data can reach.

## Decision

- A field whose token positions would pass `u32::MAX` is refused with the
  typed capacity error: the capacity variant of the engine error, carrying a
  new `FulltextPositions` kind with `used` (the position the analysis
  stopped at, a lower bound) and `limit` (`u32::MAX`).
- The text names the bound as structural, not tunable: a fulltext field holds
  at least `used` token positions, the index addresses at most `limit` per
  field, and the remedy is to split the text across several properties.
- The positioned analysis, the corpus build, and the query-side analysis
  propagate the refusal as an ordinary error. The documented invariants
  that remain assertions (a run is never empty, the analyzer table is
  non-empty) are untouched.

## Alternatives considered

- **Widen the position to `u64`.** Doubles the posting position payload for
  every index to serve a field that cannot fit in the memory ceiling
  anyway. Rejected.
- **Truncate the field silently.** Drops searchable text without telling
  the caller. Rejected.
- **Reuse an existing capacity kind.** Each existing kind names a different
  contract (graph, expression, WAL payload, adjacency, plan wire) and its
  message would mislead. Rejected.

## Consequences

- The public capacity-kind enum gains one additive variant. It is not
  marked non-exhaustive, so a downstream exhaustive match on it needs a new
  arm.
- The Rust API spec documents the new kind beside the other structural
  capacity refusals.
- A panic during an index build becomes an error the statement surfaces.
