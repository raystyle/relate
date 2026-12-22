---
type: adr
area: engine
claim: 5569811c1341aeb0f5631e61820f02fcfdc8d94b
date: 2026-12-20
deciders: Relate maintainers
name: 0954-fulltext-corpus-edit-journal
status: accepted
tags:
  - executor
  - index
  - perf
  - search
title: Journal the nodes edited since a fulltext corpus was built, and prove an exact miss from the journal
REFERENCES:
  - "[[adr/0781-fulltext-corpus-graph-cache]]"
  - "[[adr/0927-fulltext-grouping-parentheses-and-clause-modifiers]]"
  - "[[adr/0930-fulltext-profile-corpus-outcomes-and-build-time]]"
  - "[[adr/0938-fulltext-position-overflow-is-a-capacity-refusal]]"
---

# 0954: Journal the nodes edited since a fulltext corpus was built, and prove an exact miss from the journal

## Context

[ADR-0781](./0781-fulltext-corpus-graph-cache.md) serves a cached corpus only
when no write is pending at the reader's snapshot. Any committed write to a
covered label and property therefore sends the next fulltext statement
through a rebuild that re-tokenizes the whole indexed population, however
small the write and however simple the query. On a large index a single
property edit followed by one exact-term search costs a rebuild
(roughly 80 ms at 300 000 documents, 330 ms at 1 000 000) against a
posting-list lookup measured in microseconds.

The pending writes behind such a rebuild are usually a handful of property
edits. The slot knows *that* it is dirty but not *which* documents can differ
from the corpus it holds, so it cannot tell a query whose answer provably did
not change from one that needs fresh statistics.

## Decision

1. **One edit journal per slot.** Beside the commit-timestamp dirty span, a
   fulltext corpus slot records which nodes its pending writes can have
   changed: the journal names up to a fixed small number (16) of distinct
   nodes while every pending write is a node property edit, and is
   *overflowed* by any other write — a create, a delete, a label change, a
   relationship write — or by a further distinct node. An overflowed journal
   stays overflowed until the span is consumed by a build. The journal only
   over-approximates the changed set and is dropped with the span.
2. **One accessor, exactness defined by the journal.** A reader at snapshot
   `ts` may use the stale corpus together with the journal only when the
   corpus was built at or before `ts`, the journal has not overflowed, a
   write is pending at `ts`, and the reader has no uncommitted writes of its
   own. Then the only documents that can differ from the corpus at `ts` are
   the journaled nodes. A pinned reader older than the corpus, and any reader
   with scratch writes, keep the existing behavior of
   [ADR-0781](./0781-fulltext-corpus-graph-cache.md) section 2.
3. **First consumer: the exact-miss proof.** A query that parses to a single
   unqualified exact term leaf (the
   [ADR-0927](./0927-fulltext-grouping-parentheses-and-clause-modifiers.md)
   query tree's simplest form), for any index shape (one or several labels, one or
   several properties), any inner filter and any window, answers empty without
   a rebuild when the stale corpus holds no posting for the term and no
   journaled node holds the term in any indexed property at the reader's
   snapshot, tokenized by the index's own analyzer. The answer is exact: an
   empty ranked set has no scores to be stale. The slot is left dirty, so a
   later query that does hit still rebuilds and scores against fresh
   statistics. Every other query shape takes the existing path unchanged. A
   proven miss reports no scan group in `PROFILE`, as for a query that parses
   to no clauses; it is not a corpus serve and counts under
   none of the [ADR-0930](./0930-fulltext-profile-corpus-outcomes-and-build-time.md)
   corpus outcomes.
4. **Memory and budget.** The journal is at most 16 node ids per slot behind
   the slot's existing dirty lock, part of the derived index cache
   ([ADR-0781](./0781-fulltext-corpus-graph-cache.md) section 4). The proof's
   per-query work is tokenizing at most 16 property values per indexed
   property, with the statement's cancellation tick between properties; a
   value the tokenizer refuses
   ([ADR-0938](./0938-fulltext-position-overflow-is-a-capacity-refusal.md)) refuses the
   statement exactly as the rebuild would.

## Alternatives considered

- **Delta ranking over the journal** — serve *hits* from the stale corpus by
  retokenizing the journaled documents and correcting document count, term
  frequency, and average length before scoring. Measured to cut the first
  post-edit hit from rebuild cost to under a millisecond for one exact term,
  but it adds a scoring path beside the merge, and it needs a memory charge
  for the retokenized text, an observable `PROFILE` fact, and a decision
  whether corrected statistics feed the existing ranked merge instead of a
  parallel loop. Not decided here: it consumes this journal unchanged and is
  its own decision. This ADR keeps the journal shaped for it (a bounded list
  of ids, not a single id).
- **A single-node journal.** Enough for one edit, but a second edited node
  would need a replacement type before delta ranking could use it. A bounded
  list costs 128 bytes per slot.
- **In-place incremental posting updates**
  ([ADR-0781](./0781-fulltext-corpus-graph-cache.md) alternatives) — fixes
  every query shape and mutates an `Arc`-shared immutable corpus under reader
  synchronization. Still deferred.
- **Rely on a cheaper rebuild alone.** A faster rebuild lowers every post-edit
  query by a constant factor; the proof removes the rebuild for the queries it
  covers. They compose.

## Consequences

- The first absent-term search after up to 16 committed property edits of
  nodes in the index costs a posting lookup plus 16 value tokenizations
  instead of a rebuild.
- A hit, phrase, prefix, fuzzy, multi-term, grouped or qualified query after
  an edit still rebuilds exactly as before.
- Rankings, analyzers, query parsing and the `SEARCH` and procedure surfaces
  are unchanged; no public interface, flag or wire shape changes.
- A write the journal cannot name (population or relationship) forces the
  rebuild path for every query shape, as before.

## Later references

[ADR-0973](./0973-fulltext-delta-ranking-over-the-edit-journal.md) is the
consumer the alternatives list left undecided: it ranks exact-term hits from
the stale corpus plus the journaled documents, through the existing scoring
merge, with a memory charge, a `corpus_delta` PROFILE fact and a refresh
allowance. The overlay subsumes this ADR's miss proof: an absent term's
corrected document frequency is zero, so the same answer (empty, no rebuild)
comes from the one path, counted as a delta serve. The journal and its bounds
stand.
