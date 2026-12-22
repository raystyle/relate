---
type: adr
area: engine
claim: f922ddee4ddcf057142c712cbce804b0bf2cac34
date: 2026-12-16
deciders: Relate maintainers
name: 0930-fulltext-profile-corpus-outcomes-and-build-time
status: accepted
tags:
  - executor
  - observability
  - search
title: Fulltext PROFILE reports how the corpus was served and where its build time went
REFERENCES:
  - "[[adr/0778-fulltext-inverted-corpus-posting-scans]]"
  - "[[adr/0781-fulltext-corpus-graph-cache]]"
  - "[[adr/0832-parallel-fulltext-corpus-build]]"
  - "[[adr/0897-parallel-and-batched-hybrid-combine]]"
---

# 0930: Fulltext PROFILE reports how the corpus was served and where its build time went

## Context

[ADR-0897](./0897-parallel-and-batched-hybrid-combine.md) §9 gave a
fulltext `SEARCH` four PROFILE facts in the `FulltextScan*` group:
postings read, documents scored, corpus resolves served warm, corpus
resolves built. The last two cannot answer the question a slow first
search raises. A build is one of three different events: the first build
of an index in the shared graph cache (cold), a rebuild after a write
outdated the cached corpus, or a build the statement ran for itself
because the graph cache could not serve its snapshot. They cost the same
work but point at different causes (a restart, a write-heavy workload, a
long-lived reader or an uncommitted overlay). The facts also say nothing
about the build's size or where its time went. An outside contribution
asked for exactly this and proposed a second, parallel counter group; the
group already exists, so the facts belong in it.

## Decision

This ADR amends §9 of [ADR-0897](./0897-parallel-and-batched-hybrid-combine.md)
in the key set of the fulltext group only. Everything else in §9 (the
`CombineSources` records, the arm, the coordinator-side counting, the
`relate.plan/v1` spelling) stands.

1. **One group, eleven keys (ten stored).** The `FulltextScan*` group — `actual.fulltext_scan`
   in the `relate.plan/v1` document, the `FulltextScan*` keys in the plan
   arguments — splits the stored `corpus_built` count and gains the build
   work. No second group is added, and the document's `corpus_built` is kept
   as a derived key (below):

   | Plan argument | `fulltext_scan` field | Meaning |
   | --- | --- | --- |
   | `FulltextScanPostingsRead` | `postings_read` | unchanged |
   | `FulltextScanDocsScored` | `docs_scored` | unchanged |
   | `FulltextScanCorpusWarm` | `corpus_warm` | unchanged: served from the shared cache or the statement memo, no build ran |
   | `FulltextScanCorpusBuilt` | `corpus_built` | derived: `corpus_cold + corpus_rebuilt + corpus_statement_built`, emitted beside them, never a stored counter |
   | `FulltextScanCorpusCold` | `corpus_cold` | built in the shared cache from an empty slot |
   | `FulltextScanCorpusRebuilt` | `corpus_rebuilt` | rebuilt in the shared cache after a write outdated the slot |
   | `FulltextScanCorpusStatementBuilt` | `corpus_statement_built` | built by the statement: the graph cache did not serve its snapshot (uncommitted overlay, older snapshot), including a build the full statement memo keeps uncached |
   | `FulltextScanCorpusDocuments` | `corpus_documents` | documents the three kinds of build processed |
   | `FulltextScanBuildEnumerateNs` | `build_enumerate_ms` | time enumerating the indexed population |
   | `FulltextScanBuildReadTokenizeNs` | `build_read_tokenize_ms` | time reading the indexed properties and tokenizing, across the build's chunks |
   | `FulltextScanBuildAssembleNs` | `build_assemble_ms` | time assembling the corpus from the chunks |

   The `relate.plan/v1` document keeps `corpus_built` as a derived key,
   emitted after `corpus_warm`: it equals `corpus_cold + corpus_rebuilt +
   corpus_statement_built`, computed by the one sum
   (`corpus_builds()`) when the document is written and never stored as a
   counter, so no consumer of the earlier key set breaks and no parallel
   state exists. The `FulltextScanCorpusBuilt` plan argument is kept the
   same way: the emitter fills it from the same sum and the decoder reads
   the three counters, never it.
2. **Presence and the missing measurement.** The group keeps §9's rule:
   all keys together, only when a fulltext scan ran on the operator. Inside a
   present group, a build phase time of `0` means no build ran in scope
   (a corpus served warm does no build work); a phase that ran reports at
   least one nanosecond, so a measurement is never mistaken for its
   absence. `corpus_documents` is likewise `0` when no build ran. A
   build over an index with no documents reports `0` documents beside a
   nonzero build count and nonzero times. An operator with no fulltext scan
   carries no key at all, so absence of the group stays distinct from a
   present group of zeros.
3. **Levels.** The keys follow the existing counters exactly. A plain
   fulltext `SEARCH` carries them at node level. In a `COMBINE`, each
   fulltext source's record carries them beside its other `FulltextScan*`
   keys, and the node-level group behaves as it does for the existing
   counters; this ADR does not change that relationship.
4. **Where the facts are taken.** The cache tells the build closure whether
   the slot was cold or outdated; the corpus resolver records the outcome,
   the document count and the phase times once per resolve through the
   existing counting entry, which reads its inputs only while a PROFILE arm
   is armed. The build times each of its three phases once around the
   phase's whole body (the parallel chunk pass included), on the calling
   thread; no worker merges a counter and no second arming mechanism
   exists.
5. **Cost bound.** The phase clocks start only while the arm is armed. An
   un-profiled build reads one flag per build and takes no timestamp; a
   profiled one takes three timestamp pairs per build. The change adds no
   measurable cost to an un-profiled rebuild, measured against the base at
   a population of the order of 300 thousand documents (medians over at
   least five runs), and changes no document, posting, score, row or error.
6. **Surfaces.** The group is wire-visible: every surface that renders the
   plan arguments or the plan document carries the new keys in the same
   change as the implementation.

## Alternatives considered

- **A second `FulltextCorpus*` group** beside the existing one. Rejected:
  the warm and built facts would live twice, and the COMBINE records would
  need a second group.
- **Storing `corpus_built` beside the split.** Rejected: a stored total
  next to its parts is parallel state. The document derives it from the
  three counters at write time instead.
- **Merging counters from the build's worker threads.** Rejected: the
  caller times the pool's pass as a whole, so workers need no profiling
  state.
- **An `Option` for the build times.** Rejected: the group's all-or-none
  presence plus the at-least-one-nanosecond rule already separates a
  missing measurement from zero without a second presence convention.

## Consequences

- A profiled fulltext search shows whether its corpus was served warm,
  built cold, rebuilt after an edit, or built by the statement, how many
  documents the build processed and where its time went.
- `actual.fulltext_scan.corpus_built` stays in the `relate.plan/v1`
  document as a derived sum of the three build counters, so the document's
  earlier key set is a subset of the new one and no reader or client
  breaks (the Java client keeps its `corpusBuilt` field), and the
  `FulltextScanCorpusBuilt` plan argument stays too. No wire key is removed.
- A future reduction of the node-level group inside a `COMBINE` is a
  separate decision that this ADR does not prejudge.

## Later references

[ADR-0973](./0973-fulltext-delta-ranking-over-the-edit-journal.md) adds one
fact to the group, `corpus_delta` (`FulltextScanCorpusDelta`): corpus resolves
served from a stale cached corpus plus an overlay of the documents edited since
it was built. It is neither warm nor built, so the key set is twelve keys and
`corpus_built` stays the sum of the three build outcomes.
