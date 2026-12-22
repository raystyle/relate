---
type: adr
area: engine
claim: ac7823ee69aa64ae3cd6aecf50accee52d9b9e2d
date: 2026-12-08
deciders: Relate maintainers
name: 0826-ontology-apply-skipped-report-structure
status: accepted
tags:
  - ontology
  - procedures
title: "`db.ontology.apply` answers each skipped part as a structured map"
REFERENCES:
  - "[[adr/0667-ontology-procedure-parity]]"
  - "[[adr/0668-ontology-multi-pair-relationship-types-define-no-graph-type]]"
---

# ADR-0826: `db.ontology.apply` answers each skipped part as a structured map

## Context

[ADR-0667](./0667-ontology-procedure-parity.md) revised the
`db.ontology.*` contract to track the reference implementation of the
ontology procedures, and `apply`'s result row answers its skip reports —
the descriptive parts no graph type can express — as a plain list of
message strings. The reference implementation (Neo4j's
`db.ontology.apply`, published 2026-12) answers the same column as a
structured report: each entry a map naming the owning element, the
property, a closed skip kind, and the message. Relate's messages match
the reference texts exactly — the conversion reports them in the
mapper's exact formats — but the envelope around them does not. The
family is a preview feature precisely so the contract can follow the
reference ([ADR-0667](./0667-ontology-procedure-parity.md); ADR-0378).

## Decision

`skipped` becomes `LIST<MAP<STRING, ANY>>`. Each entry carries:

- `element` — the ontology entry's id;
- `property` — the property's id within the element, `null` for
  element-level reports;
- `kind` — one closed vocabulary: `NOT_REPRESENTABLE_TYPE`,
  `NO_EQUIVALENT`, `EMPTY_ELEMENT`, `AMBIGUOUS_RELATIONSHIP_TYPE`;
- `message` — the report text, unchanged.

The list stays distinct and sorted by message. The `property` cell
carries the property's id while the message names its resolved database
name, exactly as the reference does. The structured report is the
conversion's own type in `relate-ontology`, one constructor per skip
source; the specifics live in the reference documentation and the
procedure registry, as
[ADR-0667](./0667-ontology-procedure-parity.md) frames.
[ADR-0667](./0667-ontology-procedure-parity.md) flips to `accepted` with
this change — its implementation landed — and gains a Later references
note.

## Alternatives considered

- **Keep the string list.** Rejected: the family's stated goal is
  contract parity with the reference implementation; a caller porting
  between the two reads different shapes for the same facts.
- **Prefix the kind onto each string.** Rejected: still not the
  reference shape, and it loses the machine-readable element and
  property ids.

## Consequences

- User-facing under the `ontology` preview opt-in; a changelog fragment
  rides the implementation PR.
- The engine's ontology integration tests and the procedure reference
  page carry the new shape; the message texts do not change.
