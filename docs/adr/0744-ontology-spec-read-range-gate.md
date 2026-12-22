---
type: adr
area: engine
claim: c1444d5cadc77324ff82ff1412df5b01aa9c9980
date: 2026-12-01
deciders: Relate maintainers
name: 0744-ontology-spec-read-range-gate
status: accepted
tags:
  - ontology
title: Read-range Ontology Graph Spec gate over the released versions
REFERENCES:
  - "[[adr/0120-ontology-document-persistence]]"
  - "[[adr/0121-ontology-procedures]]"
  - "[[adr/0226-ontology-mappings]]"
  - "[[adr/0227-ontology-document-format]]"
  - "[[adr/0364-ontology-spec-main-gate]]"
  - "[[adr/0378-ontology-procedures-preview-gate]]"
  - "[[adr/0487-ontology-graph-spec-1-1-0-bump]]"
  - "[[adr/0667-ontology-procedure-parity]]"
  - "[[adr/0741-ontology-capability-row]]"
---

# ADR-0744: Read-range Ontology Graph Spec gate over the released versions

## Context

[ADR-0364](./0364-ontology-spec-main-gate.md) §1 and [ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md) §1 gate `db.ontology.set`'s document on exactly one schema URI — the latest released spec's — with a hard cutover at every bump: no dual gate, no alias, no migration; an older-URI document fails `set`, `get` and `apply` until resubmitted ([ADR-0227](./0227-ontology-document-format.md) §7 rejects lenient matching).

Neo4j now publishes the spec as a library family (`neo4j/ontology-graph-spec`; a Rust crate and the Java port the database's own ontology procedures decode through). Its published semantics accept the schema URL of **every released spec version** — today 1.0.0 and 1.1.0 — treating older released versions as no-op migrations that re-stamp the URL to the latest; an unreleased or unknown version fails closed. The database advertises the ceiling its library pin resolves to as the `ontology.supported.version` capability, which Relate already mirrors ([ADR-0741](./0741-ontology-capability-row.md)) off the one pin. Nothing in the family keeps or validates a document *as* an older version: one model, one schema, one latest dialect.

## Decision

1. **The gate accepts the canonical URI of every released spec version.** A document's `schema` URL is read the way the library reads it — surrounding whitespace, trailing slashes and a missing `schema.json` normalized away — and accepted when what remains is the canonical base plus a released version (`RELEASED_SPEC_VERSIONS`, today 1.0.0 and 1.1.0). The retired 1.0.0 main URI is accepted again; the draft line (a different base), unreleased versions, prerelease suffixes, patch spellings and other hosts are refused with the same authored error naming the highest supported version. This supersedes [ADR-0364](./0364-ontology-spec-main-gate.md) §1's and [ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md) §1's exact-URI rule and [ADR-0227](./0227-ontology-document-format.md) §7's lenient-matching rejection.
2. **Accepted older versions are re-stamped at `set`.** The codec's canonical form writes the canonical latest URI, so a 1.0.0-URI submission stores the exact bytes the 1.1.0 submission does; the facade's direct set keeps the submitted spelling, as it always kept the submitted bytes. A stored older-URI document opens, renders in `get` as stored, and `apply` reads through the same gate: [ADR-0364](./0364-ontology-spec-main-gate.md) §4's pre-bump refusal of the readers is superseded for content-conforming documents.
3. **Content still gates on the latest shapes.** The structural validation stays [ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md) §2's, against the latest published schema: a 1.0.0-URI document carrying a 1.0.0-only member (node or relationship `name`, constraint `label`, `tables`/`mappings`) fails on that member — the gate accepts the version, never the retired shapes. The draft-dialect pre-bump documents of [ADR-0364](./0364-ontology-spec-main-gate.md) §4's scenario therefore still fail their readers, on their shapes and their base, not on a version the library treats as released.
4. **The published library becomes the engine** in a follow-up change under this ADR: `relate-ontology`'s hand-rolled model, structural walk and codec are replaced by the crate's decode/validate/encode — the semantics the database runs — with Relate's envelopes, construct policy and converter kept on top, and the released list and the latest pin then read from the crate (`GRAPH_SPEC_VERSIONS`, `LATEST`) so [ADR-0741](./0741-ontology-capability-row.md)'s row cannot drift. The swap also adopts the library's canonical spellings (generated constraint names `<name>_<label>_<kind>`, constraint ids `<kind>_<entity>_<name>`, explicit-false shorthand flags preserved, an empty `labels` object omitted) and its required relationship `type`, superseding the corresponding hand-rolled rules of [ADR-0667](./0667-ontology-procedure-parity.md).

## Alternatives considered

- **Keep the exact-URI cutover.** Rejected: stricter than the database's own contract — a document the database accepts and re-stamps would stay unreadable in Relate for a URL spelling the published library treats as a no-op, and every future bump repeats the break for stored documents whose content already conforms.
- **Gate on the version segment alone (the library's decode layer).** Rejected: the decode layer accepts any host and any patch or prerelease spelling of a released version; the library's own core validation then requires the canonical base. Relate's one gate check enforces both — the outcome the database's full contract reaches — with the authored version error instead of a two-layer split.
- **Dual dialect (validate and keep 1.0.0 documents as 1.0.0).** Rejected: the library family has no per-version model or schema — nothing to validate against; this is the dual-validator cost [ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md) already rejected.

## Consequences

- The retired-main-URI gate tests flip to acceptance, with the re-stamp pinned byte-exact; the draft-URI, unknown-version and unknown-base refusals keep their texts.
- The pre-bump stored-document scenario splits: the draft dialect fails as before (shapes and base), while a content-conforming 1.0.0-URI document opens, renders and applies.
- The envelopes are unchanged in shape; the version envelopes fire only for URLs outside the released canonical set.
- A later released spec version joins `RELEASED_SPEC_VERSIONS` with the pin bump — still its own ADR, per [ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md)'s closing note.
- The reference and spec surfaces quoting the cutover (ontology-procedures, rust spec, CLI operations reference, the vendored-schema README) are re-based in the same change.

## Later references

- [ADR-0810](./0810-ontology-graph-spec-1-2-0-bump.md) raises the pin to 1.2.0 with the `ontology-graph-spec` 0.14.3 bump — the first later released version to join the range through this gate's mechanism; the read range, the re-stamp and the library-as-engine shape are unchanged.
- The capability row this ADR's prose names was written `ontology.supported.version` against the reference entry's earlier draft; the reference change's final spelling is `ontology.supported_version`, which [ADR-0741](./0741-ontology-capability-row.md) now follows.
