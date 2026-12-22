---
type: adr
area: engine
claim: 13359c1f60999bcba719446b063a57066820a29c
name: 0874-ontology-graph-spec-2-0-0-bump
status: accepted
tags:
  - ontology
title: Raise the ontology document gate to Ontology Graph Spec 2.0.0
REFERENCES:
  - "[[adr/0810-ontology-graph-spec-1-2-0-bump]]"
  - "[[adr/0744-ontology-spec-read-range-gate]]"
  - "[[adr/0227-ontology-document-format]]"
  - "[[adr/0226-ontology-mappings]]"
---

# ADR-0874: Raise the ontology document gate to Ontology Graph Spec 2.0.0

## Context

[ADR-0810](./0810-ontology-graph-spec-1-2-0-bump.md) raised the pin to
1.2.0 and reiterated the line every bump ADR carries: each later
released spec version joins the read range with the crate bump, and
that bump is its own ADR. This is that ADR for **2.0.0** — the spec's
first major.

Neo4j published Ontology Graph Spec 2.0.0 as the tag
`release-spec/v2.0.0` (`neo4j/ontology-graph-spec` @
`da981a8505a68d5949893ea5947cbf0e1b58bb7c`), shipped as crate
`ontology-graph-spec 2.0.0`. The crate's `version::GRAPH_SPEC_VERSIONS`
**keeps every earlier release** — `["1.0.0", "1.1.0", "1.2.0",
"2.0.0"]` with `LATEST = "2.0.0"` — so the ADR-0744 read range widens
rather than cuts over: older-version documents stay accepted and
re-stamp to the 2.0.0 canonical URI, exactly as before.

The 2.0.0 schema delta against the vendored 1.2.0 pin:

1. **The property display `name` member is removed** (upstream
   IMP-1569). `Property` loses the member entirely — not deprecated,
   removed: a property's database name is its id. The two set paths
   answer a document still carrying it differently, a pre-existing
   seam in validation depth the removal makes visible: the facade's
   direct set (`Database::commit_ontology_set`, which runs the
   structural schema gate in front of decode) **refuses** it —
   `Additional properties are not allowed ('name' was unexpected)` —
   while the procedure's `db.ontology.set` (the ADR-0667 codec path,
   which decodes with the library's drop-unknown-members policy and
   never re-runs the schema) **accepts it and drops the member**: the
   stored canonical form carries no property `name`s, the same silent
   drop every unknown member has always had on that path. Unifying the
   two depths is its own decision, not this bump's.
2. **The document `extensions` gains `tools`**: a map of `Tool`
   entries — required `type`, `name`, `description`, `query`, optional
   parameters (`ToolParameter` with a closed `ToolParameterType` enum)
   — user-declared queries the ontology's tooling may surface.
3. **Column-based mapping identification** (upstream IMP-1626): a
   relationship data-source mapping may identify its endpoints by
   columns (`IdentifierMapping`, keyed by `relationship_column`) as an
   alternative to `from_node`/`to_node` — the two members are no
   longer individually required on `RELATIONSHIP` mapping entries; the
   entry must identify its endpoints one way or the other.
4. **Mapping-reference validators** (upstream IMP-1603): the library's
   core validation now checks mapping references — a mapping's node,
   relationship, table and column references must resolve inside the
   document — refusing dangling references with the library's own
   messages.
5. The schema's extension defs are restructured (`NodeExtensions`,
   `RelationshipExtensions`, `GraphModelExtensions` as named defs);
   `Property`, `NODE`, `RELATIONSHIP` and `TargetMapping` defs change
   shape accordingly. No other closed shape narrows.

The Rust SDK delta is the same list: the model loses
`Property::name`, gains `tool.rs` and the identification types, and
the new validators join `validate`. The codec, the version facts'
shape, and every type the engine consumes otherwise are unchanged.

## Decision

### 1. The pin rises to 2.0.0 through the crate bump

- The workspace dependency moves to `ontology-graph-spec 2.0.0`;
  `MAX_SUPPORTED_SPEC_VERSION` (the crate's `version::LATEST`) and the
  accepted range (the crate's `version::GRAPH_SPEC_VERSIONS`) move with
  it — 2.0.0 joins the read range, 1.0.0/1.1.0/1.2.0 stay accepted and
  re-stamped. No gate logic changes; `PINNED_SCHEMA_URI`'s `concat!`
  literal moves to the 2.0.0 URI, pinned to
  `version::latest_schema_url()` by the existing drift test.
- The vendored schema copy is replaced in place with the tag's schema
  (byte-identical to the schema the 2.0.0 crate embeds), and
  `schema/README.md` records the new pin. The acceptance example stays
  a 1.1.0-shape document deliberately — the re-stamp path's fixture,
  and 1.1.0 remains in the accepted range.

### 2. A property's resolved name is its id

[ADR-0226](./0226-ontology-mappings.md) §2's converter resolved a
property's database name through one rule — the display `name` member
when carried, the id otherwise — consulted by the declaration and
constraint paths and the skip reports, with a refusal when two ids
resolved to one name. With the member gone the rule is the identity:
the resolved name is the id, the collision refusal's premise is
impossible (ids are unique map keys), and the rule, its collision
guard, and the refusal die together. The ADR-0826 skip-report shape is
unchanged — the report still carries the property id cell and the name
cell; the two now always carry the same value.

### 3. `tools` and column identification are carried data

The `tools` extension map and the column-based endpoint identification
are document data, like `data_source_tables`/`data_source_mappings`
and every `custom` payload before them: the crate's serde view carries
them, the library's schema and core validation (including the new
mapping-reference validators) check them, and the
[ADR-0226](./0226-ontology-mappings.md) converter compiles them to
nothing. No Relate-side validation, no converter change.

## Consequences

- `db.ontology.set`, the facade's direct set, and the vault's committed
  file accept 2.0.0-stamped documents; older released submissions are
  unchanged in behavior except one: a document still carrying the
  removed property display `name` member is **refused by the facade's
  direct set** (the structural gate) and **accepted-but-dropped by the
  procedure's set** (the codec's decode) — the stored canonical form
  never carries property `name`s. The changelog says so.
- The `ontology.supported.version` capability row reads `2.0.0` on the
  same bump; the reference documentation's "today" facts name
  1.0.0, 1.1.0, 1.2.0 and 2.0.0.
- Each later released spec version again joins the range with its pin
  bump, and that bump is again its own ADR — this note stands in
  [ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md)'s,
  [ADR-0744](./0744-ontology-spec-read-range-gate.md)'s and
  [ADR-0810](./0810-ontology-graph-spec-1-2-0-bump.md)'s line.

## Later references

- [ADR-0912](./0912-ontology-tools-catalog-and-mcp-exposure.md) adds
  Relate-side catalog extraction, reserved-name rejection, set-time tool lint
  notifications, Cypher discovery, and MCP exposure for the `tools` extension
  map introduced here. Everything else in this decision stands.
