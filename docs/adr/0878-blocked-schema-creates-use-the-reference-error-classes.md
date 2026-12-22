---
type: adr
area: surface
claim: 08ae670f67ae5f3f0193279c533fb381d80a379d
date: 2026-12-10
deciders: the maintainers
name: 0878-blocked-schema-creates-use-the-reference-error-classes
status: accepted
tags:
  - ddl
  - errors
  - clients
title: A blocked index or constraint create uses the reference's error classes, and a wrong-index-type error carries typed facts
REFERENCES:
  - "[[adr/0876-schema-ddl-notifications-on-plain-runs]]"
---

# ADR-0878: A blocked index or constraint create uses the reference's error classes, and a wrong-index-type error carries typed facts

## Context

A `CREATE <index or constraint>` without `IF NOT EXISTS` fails when the
schema already holds an object that blocks it. Measured on a real Neo4j
2026.09 (Community) over every pairing of an existing object (range, text,
point, full-text, vector, lookup index; uniqueness constraint) and every
create kind, with the same name and with an equivalent object under another
name, the failing creates split into five classes by what collided:

| What collided | Holder | Class | GQLSTATUS |
| --- | --- | --- | --- |
| same name, equivalent schema and kind | an index | `EquivalentSchemaRuleAlreadyExists` | `22N70` |
| same name, equivalent schema and kind | a constraint | `EquivalentSchemaRuleAlreadyExists` | `22N65` |
| same name, different kind or schema | an index | `IndexWithNameAlreadyExists` | `22N71` |
| same name, different kind or schema | a constraint | `ConstraintWithNameAlreadyExists` | `22N67` |
| another name, equivalent schema | an index | `IndexAlreadyExists` | `22N70` |
| another name, equivalent schema | a constraint | `ConstraintAlreadyExists` | `22N65` |

Relate makes the same fail-or-proceed decision in every comparable cell but
names the failure differently in 55 of the 56 measured failing cells: it
swaps the equivalent-schema classes for same-name and other-name creates,
reports an index-name collision as `IndexAlreadyExists` or
`DuplicatedIndexName`, and spells a constraint-name collision as prose.
Clients that branch on the class therefore see a different class than the
reference gives for the same statement.

Separately, a `SEARCH` against an index of the wrong kind fails with a
formatted string (`WrongIndexType: <name>`). The existing index's kind, the
constraint that owns it, and the kind the statement needed are not fields a
client can read.

## Decision

1. **A blocked create reports the class and GQLSTATUS in the table above**
   (two classes are new: `IndexWithNameAlreadyExists` and
   `ConstraintWithNameAlreadyExists`; `ConstraintAlreadyExists` and
   `IndexAlreadyExists` now mean the other-name equivalent-schema case). Both create
   gates choose the class from two facts — whether the name or only the
   schema collided, and whether an index or a constraint holds it — through
   one function, so the index and constraint gates cannot name the same
   collision two ways. Decisions to fail or proceed do not change.
2. **`WrongIndexType` is a typed error.** It carries the index name, the
   existing index's kind, its owning constraint when it has one, and the
   expected kind as fields on the typed engine error. Surfaces render their
   message from the fields; no code parses the message.
3. **Out of scope.** The enterprise-only constraint kinds (property
   existence, property type, node key) are refused by Community before any
   collision check in some pairings; Relate keeps its own edition policy for
   them. The reference also reports `22N73` for a constraint create that
   conflicts with an index on its own schema under another name; that
   GQLSTATUS is not modelled here, so this case carries the class
   `IndexAlreadyExists` with the `22N70` status of its class row.

## Consequences

- A client branching on the failure class of a blocked create gets the
  reference's class.
- A message that named a class by prose (`There already exists a constraint
  called ...`) now carries the class name; the prose detail stays in the
  message.
- Rust callers matching the `WrongIndexType` variant see its new fields; the
  C ABI and wire renderings keep their error code and carry the facts in the
  message and detail.

## Alternatives considered

- **Keep the current classes** and document the difference. Rejected: the
  class is the machine-readable part of the failure, and it differs from the
  reference in nearly every comparable cell.
- **Map classes only at the wire boundary.** Rejected: the engine's typed
  error would keep a second vocabulary, and embedded callers would still see
  the old classes.
