---
type: adr
area: engine
claim: 948c040f18e7ffc3037bc83225c08a68dda7a2ea
date: 2026-12-03
deciders: Relate maintainers
name: 0767-tiered-small-map-value
status: accepted
tags:
  - executor
  - memory
  - public-api
title: A map value is a tiered small map, not a BTreeMap
REFERENCES:
  - "[[adr/0170-shared-value-payloads]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
---

# ADR-0767: A map value is a tiered small map, not a BTreeMap

## Context

`Value::Map` held `Arc<BTreeMap<String, Value>>`. A `BTreeMap` leaf node
reserves eleven key/value slots up front, so a one-key map paid roughly a
kilobyte (node, `Arc` header, key allocation). A list of 500k one-key maps
peaked at about 625 MB resident against about 205 MB for one-element lists,
and 50 small maps per row over 20k rows cost about 1.2 GB. Extra keys barely
changed the total: the cost was fixed per map, not per entry. Node and
relationship properties already avoid this with the fitted `PropertyMap`.

## Decision

1. **`Value::Map` holds `Arc<ValueMap>`**, a map with the `BTreeMap` read
   API (`get`, `iter`, `keys`, `values`, `len`, key-ordered iteration,
   `insert`, `remove`) and `BTreeMap` equality, ordering and serde behavior.
2. **Tiers.** Up to 16 entries the map is a sorted `Vec<(String, Value)>`
   whose capacity is fitted to the entry count (nothing when empty, one slot
   for one entry, the next power of two otherwise — the reservation the
   workspace meter charges). Past 16 entries it is a `BTreeMap`, keeping
   logarithmic insert for large maps.
3. **Hysteresis.** A large map returns to the vector only when it falls to
   8 entries or fewer, so a map oscillating around the threshold does not
   rebuild its storage on every insert or remove.
4. **One constructor.** `Value::map(impl Into<ValueMap>)` builds a map value
   from a `ValueMap` or a `BTreeMap<String, Value>`. `ValueMap` converts to
   and from `BTreeMap` for callers that hold one.
5. **Scope.** Query parameters, rows, and DDL option maps stay plain
   `BTreeMap`s; they convert at the boundary. The C ABI, Bolt, persisted
   bytes and `relate_model::CypherValue` are unchanged.

## Consequences

- The ticket's repro peaks at about 228 MB (from 625 MB); the 50-maps-per-row
  case at about 445 MB (from 1237 MB).
- Breaking for Rust code that constructs or destructures `Value::Map`:
  construct with `Value::map(..)`; read through the same methods.
- Map values with more than 16 keys behave as before.
