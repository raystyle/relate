---
type: adr
area: engine
claim: eb0bb6b1cbdf346ee72b9f5e12fac36268a1cd0d
date: 2026-12-03
deciders: Relate maintainers
name: 0773-classify-statement-as-sent-for-access-gates
status: accepted
tags:
  - errors
  - http
  - mcp
  - result-metadata
title: Classify the statement as sent for access gates
REFERENCES:
  - "[[adr/0162-query-type-on-result-and-bolt]]"
  - "[[adr/0259-query-execution-stack-provisioning]]"
  - "[[adr/0290-syntax-error-position]]"
  - "[[adr/0332-query-type-w-rw-by-returned-columns]]"
  - "[[adr/0359-single-plan-renderer-at-the-boundary]]"
  - "[[adr/0363-query-notifications]]"
---

# 0773: Classify the statement as sent for access gates

## Context

The access gates — the MCP tools' read/write split and the HTTP Query
API's `READ` transaction guard — classified a statement by running
`EXPLAIN <statement>` and reading the plan-derived query type
([ADR-0162](./0162-query-type-on-result-and-bolt.md),
[ADR-0332](./0332-query-type-w-rw-by-returned-columns.md)). The parser
attaches the wrapped text to its errors, so a syntax error quoted the
`EXPLAIN `-prefixed text the caller never sent, with the caret eight
columns right of the caller's own column (GitHub issue #1196). The wrap
also made whole statement classes unclassifiable: `EXPLAIN PROFILE …`
does not parse, so `read_cypher("PROFILE MATCH (n) RETURN n")` failed
with a parse error instead of being served, and a `PROFILE`-prefixed
write could not be refused as the write it wraps.

## Decision

The engine gains a public `Connection::classify(cypher, params) ->
Result<QueryResult>`: the one admission sequence every statement path
shares — health and failed-transaction gates, parse, lower, plan, the
compile-time gates, on the connection's query worker
([ADR-0259](./0259-query-execution-stack-provisioning.md)), plan cache
bypassed so the tree spells the statement as written — over the **bare**
statement, followed by the plan-only `EXPLAIN` render for *every* parsed
preamble. A caller-typed `EXPLAIN` plans its inner statement; a
caller-typed `PROFILE` takes the same plan-only path and never executes
(`PROFILE` executes through normal dispatch only when actually run).

The result is the `EXPLAIN` run's shape: no columns or rows, the
plan-derived query type, the structured plan tree
([ADR-0359](./0359-single-plan-renderer-at-the-boundary.md)) and the
plan-time notifications
([ADR-0363](./0363-query-notifications.md)) — so a gate's envelope bytes
are unchanged for every statement that classified before. Parameters are
bound, so the plan is exactly the run's. A syntax error is the bare
statement's own parse error: the caller's echo, the caller's caret
column, byte-identical to what a plain run reports. Both gates consume
`classify`; Bolt is unaffected (it only passes through user-typed
`EXPLAIN`). The method is Rust-API-only: both consumers are in-process,
so no C ABI surface is added.

## Alternatives considered

- **Rebase the position at the surface** (shift the reported column back
  by the wrapped prefix and echo the bare statement): the typed position
  is already baked into the error's text before any surface sees it, so
  rebasing means re-parsing the rendered echo — duplicating the echo
  shape knowledge of
  [ADR-0290](./0290-syntax-error-position.md) into two surfaces, and
  still leaving `PROFILE`-prefixed statements unclassifiable.
- **Fall through to running the statement when the gate's parse fails**:
  unsafe — `read_cypher("PROFILE CREATE (n)")` would execute the write
  past the read gate.
- **Carry a typed error position out of the parser** instead of a baked
  string: a larger error-shape change, and unnecessary once no surface
  wraps the statement.

## Consequences

- A gate syntax error quotes the statement as sent, CLI-parity caret
  included; `PROFILE`-prefixed reads are served, `PROFILE`-prefixed
  writes are refused as writes, and a caller-typed `EXPLAIN`
  (`CYPHER`-prefixed included) classifies its inner statement.
- Classification never executes what it plans: a planned write leaves
  the graph untouched under any preamble.

## Later references

- [ADR-0774](./0774-classify-on-every-client-surface.md) rolls the
  classifier out to every client surface (the C ABI, the language
  clients, Python, WASM); the "Rust-API-only" scoping above applied to
  the access gates alone.
