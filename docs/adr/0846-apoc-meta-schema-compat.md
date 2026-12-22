---
type: adr
area: cypher
claim: 018155b07d5a8e5528dd095bd3c26a5211c6ee0b
date: 2026-12-09
deciders: Relate maintainers
name: 0846-apoc-meta-schema-compat
status: accepted
tags:
  - dialect
  - procedures
title: apoc.meta.schema — read-only compat procedure over the inferred schema
REFERENCES:
  - "[[adr/0112-inferred-schema-procedures]]"
  - "[[adr/0497-catalogue-corpus-alignment]]"
  - "[[adr/0699-compat-callables]]"
---

# ADR-0846: apoc.meta.schema — read-only compat procedure over the inferred schema

## Context

Neo4j's official MCP server (`mcp-neo4j-cypher`) answers its
`get_neo4j_schema` tool with
`CALL apoc.meta.schema({sample: 1000}) YIELD value RETURN value`
([relatedb/relate#1500](https://github.com/relatedb/relate/issues/1500)).
Against `relate serve --bolt` the call fails `ProcedureNotFound`, so an
agent driving a Relate store through Neo4j's own MCP server cannot read
the schema — reads and writes otherwise work.

[ADR-0699](./0699-compat-callables.md)'s compat callables answer a foreign
procedure name with a maintainer-authored Cypher body. That form does not
fit here: `apoc.meta.schema`'s result is one nested map *keyed by* the
store's labels and relationship types — dynamic map keys a static Cypher
body cannot build. What remains is [ADR-0497](./0497-catalogue-corpus-alignment.md)'s
first way: a Rust row producer beside the `db.schema.*` producers
([ADR-0112](./0112-inferred-schema-procedures.md)), whose inferred-schema
scan already yields almost every fact the output map carries.

The output contract was recorded against Neo4j's movies demo server
(`neo4j+s://demo.neo4jlabs.com`, APOC installed), both with
`{sample: 1000}` and with no argument — identical output:

- `value` is one map keyed by label **and** relationship type.
- A node entry: `{type: "node", count, labels: [], properties: {name:
  {type, array, existence, indexed, unique}}, relationships: {TYPE:
  {count, direction: "in"|"out", labels: [other-end labels], properties}}}`.
- A relationship entry: `{type: "relationship", count, properties: {name:
  {type, array, existence, indexed}}}`.
- Property `type` is the Cypher type name in caps (`STRING`, `INTEGER`,
  `LIST`, …); a list-typed property renders `type: "LIST"` with
  `array: true`.
- `indexed`/`unique`/`existence` reflect the catalog (indexes,
  uniqueness, existence constraints), not the data: on the demo graph
  `Movie.title` is `indexed: true, unique: true` while `existence` is
  `false` everywhere.
- Upstream's per-direction relationship counts are a sampling artifact:
  on the demo graph every `out` count is 0 or 1 regardless of the
  `sample` value, while the `in` counts are exact. The map's consumer
  (`mcp-neo4j-cypher`) reads the structure — types, properties,
  relationship adjacency — not these counts.

## Decision

A new built-in procedure, registered in the canonical signature registry
like any other:

```
apoc.meta.schema(config = {} :: MAP) YIELD value :: MAP    — READ, listed
```

- **Row producer, not a compat-callables body** — the dynamic-keyed
  output map rules the [ADR-0699](./0699-compat-callables.md) rewrite out;
  the producer lives beside the `db.schema.*` producers and reuses their
  inferred-schema scan ([ADR-0112](./0112-inferred-schema-procedures.md)).
- **`config` is accepted and ignored** — every count is exact, the same
  policy the corpus pins for `apoc.meta.graph`. A null map behaves like
  the default (upstream treats missing and null config alike).
- **Grouping is per single label**, matching upstream's keyed-by-label
  map: a multi-label node contributes to each of its labels' entries.
  The entry's `labels` list is always empty — upstream fills it with
  co-occurring labels, a fact the inferred scan does not track and the
  consumer does not read.
- **Property types** are the bare `valueType()` names; `LIST<…>`
  collapses to `LIST` with `array: true`. A property observed with
  several types reports the sorted distinct names joined by ` | `
  (upstream's mixed-type spelling was not recorded; the demo graph has
  no mixed-type property).
- **`indexed`, `unique`, `existence`** read the catalog: any index on
  `(label, property)`, a uniqueness/key constraint, an existence
  constraint — never inferred from the data.
- **Counts are exact**, per direction inside a node entry's
  `relationships` block and in total on the top-level entries. This
  deliberately diverges from upstream's sampled `out` counts (see
  Context): exact is strictly more useful, and nothing in the recorded
  consumer contract reads the artifact values.

## Consequences

- `mcp-neo4j-cypher`'s `get_neo4j_schema` works unmodified against
  `relate serve --bolt`; every other surface (CLI, Python, Bolt, HTTP,
  MCP) answers the call through the same registry row.
- `SHOW PROCEDURES` lists the procedure and compile-time `CALL`
  validation checks its signature, both from the one registry table.
- The scan is the ADR-0112 entity scan plus one relationship pass for
  the adjacency block — cost proportional to the graph, paid per call,
  like its `db.schema.*` siblings.
