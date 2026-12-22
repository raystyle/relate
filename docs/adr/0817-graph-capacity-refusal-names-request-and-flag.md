---
type: adr
area: engine
claim: 8f94533325d81b80409d5ea7c4c605f2a0f7b7d7
name: 0817-graph-capacity-refusal-names-request-and-flag
status: accepted
tags:
  - memory
title: The graph capacity refusal names the refused write and the cap flag
REFERENCES:
  - "[[adr/0042-graph-memory-limit]]"
  - "[[adr/0307-bolt-failure-carries-neo4j-status-codes]]"
---

# ADR-0817: The graph capacity refusal names the refused write and the cap flag

## Context

The live graph + index cap (ADR-0042) refuses a growing write with
`capacity exceeded: used={used} limit={limit}`. `used` is the size the write
was checked at — the store's charge before the write — so a refusal on a
near-empty store reads `used=258 limit=20000`, which looks like ample room.
The message names neither the size of the refused write nor the flag that
sets the cap.

## Decision

1. **The graph line gains the refused write's size and the remedy.**
   `capacity exceeded: used={used} limit={limit} requested={requested}
   (raise --logical-graph-size-limit)`. The original text stays a prefix, so
   a consumer matching `capacity exceeded` is unaffected.
2. **`requested` is the refusable share of the refused batch** — the bytes
   admission charges against the cap, excluding GC-reclaimed spill
   (ADR-0529). `used` keeps its documented
   meaning; `used + requested` is the size the store would have reached.
3. **The size travels on the kind.** `CapacityKind::Graph { requested }`
   carries it; `Error::Capacity { used, limit, kind }` keeps its shape, so
   every surface's status mapping is unchanged.
4. **The help states the cap's scope**: it refuses growing writes only;
   reads and a `--read-only` open are not refused.

## Consequences

- The Bolt FAILURE message and the Rust `Display` change together, one
  rendering path.
- The other capacity kinds are untouched.
