---
type: adr
area: engine
claim: c885b3714c55adf2ce9e348f3e00d56af8a4f2c0
date: 2026-12-09
deciders: Relate maintainers
name: 0861-load-csv-file-drops-local-scheme
status: accepted
tags:
  - cypher
  - functions
  - load
title: LOAD CSV file() drops the file scheme of a local URL
REFERENCES:
  - "[[adr/0081-opt-in-load-csv-file-capability]]"
  - "[[adr/0731-load-csv-position-functions]]"
---

# 0861: LOAD CSV file() drops the file scheme of a local URL

## Context

[ADR-0731](./0731-load-csv-position-functions.md) made `file()` the source
exactly as the query spelled it, so that no resolved host path reaches a
query author ([ADR-0081](./0081-opt-in-load-csv-file-capability.md)). For a
local URL that spelling still differs from Neo4j: reading
`file:///people.csv`, Neo4j answers `///people.csv`, with the `file:` scheme
removed, while Relate answered the URL unchanged.

## Decision

- **`file()` is the spelled source minus a leading `file:` scheme.** A local
  URL `file:///people.csv` reports `///people.csv`; the remainder is kept
  byte for byte, so the answer is Neo4j's for a local URL.
- **The rule is one prefix strip at the point the clause records the
  source.** The scheme is matched in lower case, as the local-file policy
  accepts only that spelling of a local URL; every other spelling is
  reported as written. That covers bare relative paths such as `rows.csv`
  and `http(s)` URLs, which carry no host path.
- **The host-path guarantee is unchanged.** The reported text is derived
  from the query's own string, never from the resolved, confined path, so
  the root and any symlink target stay hidden.
- This supersedes only the spelling rule for `file()` in
  [ADR-0731](./0731-load-csv-position-functions.md); its position-on-the-row
  design, `null` outside `LOAD CSV`, and `linenumber()` stand.

## Consequences

- A local `file:` URL now answers as Neo4j does; the one remaining difference
  from Neo4j is that a bare relative source is reported as spelled, not as
  an absolute path.
- Code comparing `file()` to the full URL it passed sees the scheme gone.

## Alternatives considered

- **Keep the full URL.** Simplest, but a known divergence from Neo4j for
  the common local form. Rejected.
- **Report the resolved absolute path.** Neo4j's answer for a bare path, but
  it exposes the host directory layout to query authors and breaks
  [ADR-0081](./0081-opt-in-load-csv-file-capability.md). Rejected.
