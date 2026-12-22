---
type: adr
area: surface
date: 2026-12-11
deciders: the maintainers
name: 0899-toon-flattened-graph-values
status: proposed
claim: 0e5e7943b485bb6d460eec77d8d6eba1ce283f8e
tags:
  - api
  - cli
  - output
title: An opt-in flattened TOON mode — graph values as columns, never a change to `--mode toon`
REFERENCES:
  - "[[adr/0239-format-flag-spelling-and-toon-mode]]"
  - "[[adr/0403-in-band-truncation-records]]"
  - "[[adr/0407-agent-mode-override-ladder]]"
  - "[[adr/0426-toon-piped-default-for-agent-runs]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0876-schema-ddl-notifications-on-plain-runs]]"
---

# ADR-0899: An opt-in flattened TOON mode — graph values as columns, never a change to `--mode toon`

## Status

Proposed. The number and the claim are minted; the `accepted` flip rides the implementation PR.

## Context

`--mode toon` (ADR-0239) renders one `rows[N]{columns}:` header plus one
comma-separated line per row, with every non-scalar cell — node,
relationship, path, list, map — as inline compact JSON (the `jsonl`
projection). The JSON encoding of a graph value is the verbose part:
`{"kind":"node","id":0,"labels":["Person"],"properties":{"born":1964,"name":"Keanu"}}`
spends most of its tokens on the envelope, not the data.

The proposal is a flattened TOON: a node column `p` expands
to `p._id`, `p._labels`, `p.name`, …; a relationship column `r` expands to
`r._type`, `r._start`, `r._end`, `r.role`, …; a path column renders as a
Cypher pattern string; lists and maps stay compact JSON in one cell.
Measured on the Movies graph, TOON comes out at ~63% of JSON tokens
overall.

A format change is a contract change: agents may already parse today's
`--mode toon` shape. This proposal is therefore a **new opt-in mode**
(`--mode toon-flat`), never a change to `--mode toon`.

## Measurement (2026-12-11, cl100k_base)

One representative row — `RETURN a, r, m, p, [1,2] AS l, {x:1} AS mp` over
`(:Person {name:"Keanu", born:1964})-[:ACTED_IN {role:"Neo"}]->(:Movie {title:"The Matrix"})`:

| Shape | chars | tokens |
| --- | --- | --- |
| Today's TOON (nested compact JSON) | 576 | 180 |
| Flattened, option (a) fixed entity columns | 332 | 140 (78%) |
| Flattened, option (c) full per-property union | 273 | 117 (65%) |

The saving concentrates on graph values; scalar-heavy rows barely move.

## Decision

Add `--mode toon-flat`, an opt-in sibling of `--mode toon` with the same
header/line grammar and these flatten rules:

- A **node** column `p` expands to `p._id`, `p._labels` (comma list,
  TOON-quoted when a label needs it), and the property columns the chosen
  header strategy admits.
- A **relationship** column `r` expands to `r._id`, `r._type`, `r._start`,
  `r._end`, and the same property rule.
- A **path** column renders as the Cypher pattern string
  `(:Person {name:Keanu, born:1964})-[:ACTED_IN {role:Neo}]->(:Movie {title:The Matrix})`.
- Lists, maps, and scalars are unchanged (compact JSON / bare tokens).
- `_labels` keep their store order (the engine's one ordering); property
  columns are ordered by first appearance across the column set (insertion
  order, deterministic per query).
- Property values inside a pattern string or a `_props` cell are
  JSON-escaped (quotes, commas, newlines), the same escaping the inline
  JSON rule already applies.

### The header-union fork

The header must be complete before the first row (the format's grammar),
and the executor streams rows (ADR-0555) — a header that depends on the
union of property keys across all rows conflicts with streaming. Three
options:

- **(a) Fixed entity columns (recommended).** `p._id`, `p._labels`, and a
  single `p._props` column holding the properties as one compact JSON
  object. No union: the header is known from the column list alone, so
  streaming is untouched. Measurement above: 78% of today's tokens on the
  probe row — the sweet spot without the fork. Round-trip is clean (one
  JSON object per entity, no key-collision rules).
- **(b) Bounded union.** The first N rows (a small cap, charged per
  ADR-0463) are buffered to grow the header; keys first seen after the cap
  fall back into `_props`. Keeps most of option (c)'s saving on uniform
  results while staying streamed past the cap; the overflow rule is one
  more contract to document and pin.
- **(c) Full per-property union (ruled out).** The header needs every row's
  keys — an unbounded buffer, rejected under ADR-0555 unless the row cap
  (ADR-0403) provably bounds it, which it does not for uncapped runs.

### Counters and meta entries

Today's TOON carries `timings:` and `planCache:` (pinned by ADR-0876 and
ADR-0403) and no mutation counters. The ticket's shape wants counters
always reported and no timings/bookmarks. `toon-flat` keeps `timings:` /
`planCache:` as-is (dropping them is a separate contract change and agents
read `planCache` for cache-hit analysis) and **adds** `counters:` — the
non-zero mutation counters as one inline compact JSON entry, always
present when non-zero, matching the json family's stats.

## Consequences

- A new output mode: `--help`, `docs/api/cli/spec.md`'s flag table and the
  formatter spec gain the row; the mode is parseable by the same TOON
  readers (one header, one line per row) with wider column sets.
- `--mode toon` is byte-identical before and after; nothing that parses
  it today breaks.
- Option (a) ships first; (b) is a follow-up only if the `_props` JSON
  cells prove to be the bottleneck in agent transcripts.

## Alternatives considered

- **Change `--mode toon` in place.** Rejected: a silent contract change for
  agents parsing today's shape.
- **Full union (option (c)).** Rejected: unbounded buffering violates
  ADR-0555.
- **Do nothing.** The measurement (65–78% on graph-heavy rows) says the
  saving is real and cheap to keep optional.
