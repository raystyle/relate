---
type: adr
area: engine
claim: edf608aa109d6a4c788868017fe7aa4a49a88f79
date: 2026-12-12
deciders: Relate maintainers
name: 0903-node-relationship-accessors
status: accepted
tags:
  - api
  - executor
title: Node and Relationship expose labels, type and properties through accessors
REFERENCES:
  - "[[adr/0900-token-dictionaries-and-label-sets]]"
---

# 0903: Node and Relationship expose labels, type and properties through accessors

## Context

`relate_core::Node` and `Relationship` are public structs whose label list,
relationship type and property map are public fields
(`labels: Arc<Vec<String>>`, `rel_type: String`,
`properties: Arc<PropertyMap>`). Every surface reads them directly, and every
node the engine hands out carries an owned, already-built string vector and
property map.

[ADR-0900](./0900-token-dictionaries-and-label-sets.md) keeps label text out
of the engine: a node leaves the engine as a compact record of ids, and its
label strings and property map are built when a caller reads them or a surface
encodes them. That is impossible while the data is a public field, because a
field must already exist.

## Decision

1. **The fields become private and are read through accessors.**
   `Node::labels()` and `Node::properties()`; `Relationship::rel_type()` and
   `Relationship::properties()`. Identifiers (`id`, `start`, `end`) stay public:
   they are plain copies with no deferred form.
2. **Construction goes through constructors**, `Node::new(id, labels,
   properties)` and `Relationship::new(id, start, end, rel_type, properties)`,
   so no struct literal fixes the representation. Code that needs the shared
   handles (`Arc` clones) gets them through explicit `*_arc` accessors.
3. **This decision changes no behaviour and no representation.** The accessors
   return the owned data the fields hold today. It is a separate, mechanical
   step so the follow-up that gives a node a second, interned backing (built on
   access from the dictionaries) changes no call site.
4. The Rust surface's documentation (`docs/api/rust`) and the client
   reference files describing nodes are updated in the same change.

## Alternatives considered

- **Keep the fields and add a parallel lazy type.** Rejected: two node types
  leak into every surface and every operator that accepts either.
- **Accessors only on the new interned node, fields on the old.** Rejected for
  the same reason, and because the old shape would keep blocking the change.
- **Public accessors but keep the fields public.** Rejected: a public field is
  a promise any caller can keep relying on, so the representation could never
  change.

## Consequences

- Source-breaking for Rust code that reads or builds `Node` and `Relationship`
  by field; the repository is private and has no external users yet.
- All in-repo readers (the engine, Bolt, Python, the formatter, Arrow, the
  loader, MCP and the CLI) migrate in one change, mechanically.
- The representation behind `labels()` and `properties()` is free to change
  without another API break.
