---
type: adr
area: engine
claim: 33550da5acb9ae84e730c1ea55240d41ff2a5423
name: 0810-ontology-graph-spec-1-2-0-bump
status: accepted
tags:
  - ontology
title: Raise the ontology document gate to Ontology Graph Spec 1.2.0
REFERENCES:
  - "[[adr/0744-ontology-spec-read-range-gate]]"
  - "[[adr/0487-ontology-graph-spec-1-1-0-bump]]"
  - "[[adr/0227-ontology-document-format]]"
---

# ADR-0810: Raise the ontology document gate to Ontology Graph Spec 1.2.0

## Context

[ADR-0744](./0744-ontology-spec-read-range-gate.md) moved the ontology
document engine to the published `ontology-graph-spec` crate (§4) and
made the spec-version gate a read range over the released set (§1/§2):
`RELEASED_SPEC_VERSIONS` and `MAX_SUPPORTED_SPEC_VERSION` alias the
library's own version facts, so the accepted range and the ceiling move
with the crate pin. Its consequences note — echoing
[ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md)'s closing note —
says each later released version joins the set with the pin bump, and
that bump is still its own ADR. This is that ADR for 1.2.0.

Neo4j has published **Ontology Graph Spec 1.2.0** as the tag
`release-spec/v1.2.0` (`neo4j/ontology-graph-spec` @
`4bd577bfc304a172a7bffa4c861b20466182b469`), shipped as crate
`ontology-graph-spec 0.14.3` — the first release whose
`version::GRAPH_SPEC_VERSIONS` carries `1.2.0`. A diff of the published
schema against the vendored 1.1.0 pin shows one structural change,
purely additive; everything else — the `Neo4jType` enum, the constraint
and index shapes, `RelationshipTarget`, every required list and every
`additionalProperties` closure — is unchanged:

1. Every data-source mapping entry — `NODE`, `RELATIONSHIP` and
   `QUERY` — gained `custom`, a free-form object of the same closed
   value domain the document-level and element `custom` members already
   take (booleans, integers, floats, strings, lists, string-keyed maps;
   nulls refused by the library's `CustomValue` decode).

No member was removed or narrowed, so every 1.1.0 document is a valid
1.2.0 document and the two versions are one-way compatible: the
migration for any older submission is resubmitting unchanged bytes —
the gate re-stamps accepted older versions to the latest canonical URI
at `set` ([ADR-0744](./0744-ontology-spec-read-range-gate.md) §2),
which it already did for 1.0.0 and 1.1.0.

The 0.14.2 → 0.14.3 crate delta also carries migration-side mapping of
OGS property types to known data-model types and file-filter support in
the extension model — library behavior under the same public surface,
no Relate-side decision.

## Decision

### 1. The pin rises to 1.2.0 through the crate bump

- The workspace dependency moves to `ontology-graph-spec 0.14.3`;
  `MAX_SUPPORTED_SPEC_VERSION` (the crate's `version::LATEST`) and the
  accepted range (the crate's `version::GRAPH_SPEC_VERSIONS`) move with
  it — 1.2.0 joins the read range, 1.0.0 and 1.1.0 stay accepted and
  re-stamped. No gate logic changes.
- `PINNED_SCHEMA_URI`'s `concat!` literal — the one spelling a `const`
  cannot derive from the library — moves to the 1.2.0 URI, pinned to
  `version::latest_schema_url()` by the existing drift test.
- The `ontology.supported.version` capability row reads the pin, so it
  answers `1.2.0` on the same bump; the stored canonical form re-stamps
  to the 1.2.0 URI, exactly as ADR-0744 §2 re-stamped to 1.1.0's.

### 2. The vendored schema copy follows the release

`schema/ontology-graph-spec.schema.json` is replaced in place with the
tag's schema, byte-identical to the schema the 0.14.3 crate embeds —
the runtime copy the engine validates against is the crate's own
([ADR-0744](./0744-ontology-spec-read-range-gate.md) §4); the vendored
copy remains the human-readable source and the fixture the schema-shape
acceptance tests walk. `schema/README.md` records the new pin. The
acceptance example (`schema/example.json`) stays a 1.1.0-shape document
deliberately: it is the re-stamp path's fixture, and 1.1.0 remains in
the accepted range.

### 3. Mapping-entry `custom` is carried data, not converter input

The crate's serde view carries the new member
(`IndexMap<String, CustomValue>`), the closed-value domain is the
library's — a null inside it fails decode with the library's own
message, like every other `custom` payload — and the
[ADR-0226](./0226-ontology-mappings.md) converter compiles it to
nothing, exactly as it does the document-level `custom`. No hand-rolled
validation exists to update ([ADR-0744](./0744-ontology-spec-read-range-gate.md) §4).

### 4. Fixtures that name the latest URI move with the pin

The shared test fixtures whose `older_released` twin is derived by
substituting the pinned URI must carry the latest canonical URI — the
substitution asserts it — so they are re-stamped to 1.2.0. Older-version
*input* fixtures (1.0.0- and 1.1.0-stamped documents) stay as they
are: they exercise the read-range acceptance leg. The schema-shape test
is renamed to the published 1.2.0 schema and its `$defs` member table
gains the three mapping-`custom` rows; the mapping-entry coverage gains
a carry test and a null-refusal row.

## Consequences

- `db.ontology.set`, the facade's direct set, and the vault's committed
  file accept 1.2.0-stamped documents; older released submissions are
  unchanged in behavior. Stored documents are never re-validated
  ([ADR-0364](./0364-ontology-spec-main-gate.md) §4, unchanged through
  [ADR-0744](./0744-ontology-spec-read-range-gate.md)): a stored
  1.1.0-canonical document renders verbatim and applies through the
  same gate.
- The vault, `docs/reference/ontology-procedures.md`, and the
  capability listing's "today" facts name 1.0.0, 1.1.0 and 1.2.0.
- The capability row this ADR's prose names was written
  `ontology.supported.version` against the reference entry's earlier
  draft; the reference change's final spelling is
  `ontology.supported_version`, which
  [ADR-0741](./0741-ontology-capability-row.md) now follows.
- Each later released spec version again joins the range with its pin
  bump, and that bump is again its own ADR — this note stands in
  [ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md)'s and
  [ADR-0744](./0744-ontology-spec-read-range-gate.md)'s line.
