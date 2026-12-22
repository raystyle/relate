---
type: adr
area: surface
claim: b5cd58ad9f42163706cd7227340ab4fdaf155b6c
name: 0729-show-databases-advertised-address
status: accepted
tags:
  - bolt
  - conformance
title: SHOW DATABASES address is the serving surface's bound address, null when embedded
REFERENCES:
  - "[[adr/0116-fixed-namespaces-community-edition-semantics]]"
  - "[[adr/0142-browser-compat-record-shapes]]"
---

# ADR-0729: SHOW DATABASES address is the serving surface's bound address, null when embedded

## Context

[ADR-0142](./0142-browser-compat-record-shapes.md) made the `address` column of `SHOW DATABASES` the constant
`localhost:7687`, because Neo4j Desktop builds the instance id
`name@address` and rejects an empty one. The constant is wrong in two
ways: a server bound to another port or host reports an address nothing
listens on, and the embedded engine, which listens nowhere, reports an
address at all. The reference engine reports the address a client reaches
the member at.

Desktop and Browser reach a store only over Bolt or HTTP, so the case
ADR-0142 protected — a client that needs a non-empty address — always has
a bound listener to read it from.

## Decision

1. **`address` is the bound `host:port` of the serving surface**, in
   every row and every namespace, read from the listener's
   bound port (an ephemeral `--bolt 0` reports the real port, never
   `:0`).
2. **`address` is null when no surface serves the store** — the embedded
   `Database`, the query session, tests.
3. **The address is an open option**, `OpenOptions::advertised_address:
   Option<String>`, installed once on the pre-share `StoreServices`
   bundle beside the CSV policy and the preview set, so every namespace
   and a follower's reload see it. `SHOW DATABASES` reads it; nothing
   else does.
4. **Openers bind before they open.** `relate_bolt::serve_on` binds its
   listener first and passes the bound address in. `relate serve` already
   binds every listener before the open; it advertises Bolt's endpoint
   when `--bolt` is set, otherwise HTTP's, as the bound port beside the
   `--host` value (the same host form the discovery document's
   `bolt_direct` uses). The MCP listener never advertises: it is an agent
   transport, not a target Desktop or Browser connects to.

This supersedes the `address` constant in ADR-0142 §4 and its evidence
item 4's remedy; every other ADR-0142 value is unchanged.

## Consequences

- A host embedding `relate_bolt` or the CLI's serve path gets a truthful
  address without configuration; a host serving through its own
  listener sets `OpenOptions::advertised_address` itself.
- The `address` column's type is `STRING` for a served store and `null`
  for an embedded one; clients that read it embedded now see null.
- Multi-surface serves advertise one address (Bolt first); a per-surface
  address is not modeled.
