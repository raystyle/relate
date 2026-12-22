---
type: adr
area: cli
claim: 8c879dde168b9e317ce51d025ecdec1d02daf290
date: 2026-12-21
deciders: the maintainers
name: 0987-envelope-effect
status: accepted
tags:
  - output
title: The CLI envelope reports whether a statement wrote
REFERENCES:
  - "[[adr/0162-query-type-on-result-and-bolt]]"
  - "[[adr/0195-result-envelope-mode]]"
  - "[[adr/0309-bolt-summary-metadata-neo4j-4-4]]"
  - "[[adr/0402-zero-effect-write-notes]]"
---

# ADR-0987: The CLI envelope reports whether a statement wrote

## Context

The CLI prints a stderr note for a batch write that changed nothing (ADR-0402), but a client
holding only `--mode envelope` cannot reproduce it: the envelope carries no counters, and a
`queryType` only beside a plan. Counters plus the plan-derived query type are not a faithful
substitute (ADR-0402): a catalog change is a write with every counter zero, and a write-routed
read (a read-only `CALL {}` or `LOAD CSV`) has a `w` type with every counter zero. The engine
already records the exact fact as `QueryResult::effect` (`none`, `attempted`, `applied`), but it
is published on the Rust result only.

## Inventory

Where each piece of result metadata is exposed today:

| Surface | Counters | Query type | Effect |
| --- | --- | --- | --- |
| Rust | yes | yes | yes |
| C ABI | yes | yes | no |
| Python | yes | yes | no |
| HTTP Query API v2 | yes (`counters`) | no | no |
| MCP | yes | no | no |
| WASM | yes | yes | no |
| Bolt | yes (`stats`) | yes (`type`) | no |
| CLI `--mode envelope` | no | only beside a plan | no |

Existing fields carry counters and query type everywhere except the CLI envelope. Nothing but
the Rust result carries the effect.

## Decision

1. Every envelope carries `queryType` (the existing key, now unconditional), `counters` (the
   11 canonical counters, under the key the HTTP Query API already uses) and `effect`.
2. `effect` is the one new field: `none`, `attempted` or `applied`, the `StatementEffect`
   spelling. A client reproduces the ADR-0402 note as `effect == "attempted"`.
3. The field is added to the CLI envelope only, because that is the one surface that had no
   carrier. Bolt, HTTP, MCP, the C ABI, Python and WASM are unchanged, so nothing a Neo4j
   driver reads on Bolt moves. A later ADR may carry `effect` to them.
4. The stderr note, its wording, and the stdout of every other output mode are unchanged.

## Consequences

- Additive for envelope consumers: existing keys keep their meaning, and `queryType` now
  appears on every envelope instead of only beside a plan.
- Agents driving `--mode envelope` can detect a zero-effect write without parsing stderr.
- Recordings of `--mode envelope` output change shape and need a re-record downstream.
