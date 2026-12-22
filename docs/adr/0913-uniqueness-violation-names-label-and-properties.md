---
type: adr
area: engine
claim: 973407ec58d1eca60ba7461e546e955c777d0ece
date: 2026-12-12
deciders: Relate maintainers
name: 0913-uniqueness-violation-names-label-and-properties
status: accepted
tags:
  - catalog
  - semantics
  - write-path
title: A uniqueness violation names the constraint's label and property keys beside its name
REFERENCES:
  - "[[adr/0172-incremental-constraint-validation]]"
  - "[[adr/0174-committed-catalog-constraint-rechecks]]"
  - "[[adr/0307-bolt-failure-carries-neo4j-status-codes]]"
  - "[[adr/0439-commit-time-uniqueness]]"
  - "[[adr/0765-uniqueness-checked-at-the-write]]"
---

# 0913: A uniqueness violation names the constraint's label and property keys beside its name

## Context

A uniqueness violation renders as ``ConstraintValidationFailed: `<name>`
uniqueness`` (prefixed `semantic error: ` by the typed variant's Display).
Only the constraint's name appears. A constraint declared without an
explicit name gets a generated one, so the person who hits the error —
or the framework translating it — cannot tell which label and which
properties collided without a catalog lookup. Tools that translate
database errors for application code match on the label and the property
in the message; the Neo4j text for the same condition names both. The
endpoint-label violation already names the relationship type, the end,
the relationship id and the labels found, so the uniqueness violation is
the one constraint failure whose text cannot be acted on alone.

The text is also a pinned contract:

- [ADR-0172](./0172-incremental-constraint-validation.md),
  [ADR-0174](./0174-committed-catalog-constraint-rechecks.md),
  [ADR-0439](./0439-commit-time-uniqueness.md) and
  [ADR-0765](./0765-uniqueness-checked-at-the-write.md) each state that the
  rejection keeps the pinned text (and class).
- `Error::UniquenessViolation { name }` is a public typed variant whose
  Display is documented as byte-identical to the historical rendering.
- About twenty tests across the core, error-classification, executor,
  engine, Bolt and example surfaces assert the exact string.

Changing the text therefore needs a decision of its own, not a drive-by
edit.

## Decision

1. **The pinned prefix stays; a suffix names the label and the property
   keys.** The message becomes

   ```
   semantic error: ConstraintValidationFailed: `<name>` uniqueness (label `<L>`, properties `<p1>`, `<p2>`)
   ```

   with a single property rendered as `properties `<p>``. A relationship
   constraint names its type under the same `label` word the catalog
   already uses for both kinds (`ConstraintDef.label`). Every consumer
   that matches the prefix ``ConstraintValidationFailed: `<name>`
   uniqueness`` keeps matching; the class, the GQLSTATUS and the Neo4j
   status code are unchanged.
2. **No value is echoed.** The offending property values can carry user
   data into logs and wire traces; the message names which constraint
   and which keys collided, never the values. Echoing a value is a
   separate decision.
3. **The typed variant carries the facts.** `Error::UniquenessViolation`
   gains `label: String` and `properties: Vec<String>` beside `name`, so a
   consumer reads them typed rather than parsing the text. The
   constructor takes the constraint definition's three facts at the
   three raise sites (the incremental validator, the full scan, the
   write-time check), each of which already holds the definition; the
   write-time record keeps the facts instead of the bare name.
4. **One rendering.** The suffix is composed in one function beside the
   existing detail helper, so the Display, the bare detail used by
   constraint-creation failures, and the typed-detail re-rendering stay
   one spelling.
5. **Unchanged:** which writes violate a constraint, when the violation
   is raised, the retry and conflict behaviour of commit-time
   uniqueness, the error class and codes, and every other constraint
   message.

## Consequences

- The twenty-odd tests that assert the exact old string move to the new
  one (core, error classification, executor constraint validation and
  call tests, engine persistence and shared test values, Bolt failure
  rendering, and the recorded example output). A shared test helper
  holds the spelling once on the engine side.
- The public variant changes shape: a downstream `match` that names the
  field list exhaustively (`UniquenessViolation { name }`) must add `..`
  or the new fields; the Rust API spec and the changelog say so.
- The Bolt surface carries the longer message text; the status code and
  classification table in [ADR-0307](./0307-bolt-failure-carries-neo4j-status-codes.md)
  do not move.
- Cost: two short strings per raised error, on the error path only; no
  storage, no memory on the hot path.
- Each of ADR-0172, ADR-0174, ADR-0439 and ADR-0765 gains a **Later
  references** note: the text they pin gains the suffix; their decisions
  are otherwise unchanged.

## Alternatives considered

- **Keep the text and enrich only the Bolt failure message.** Rejected:
  it splits one message into two renderings, and embedded and CLI callers
  would still see the bare name.
- **Echo the offending value, as Neo4j does.** Deferred: the value can
  carry user data into logs and traces; it needs its own ruling.
- **Leave it as is and document that the name is the only identity.**
  Rejected: generated names are opaque, and the label and keys are exactly
  what a person needs to act on the error.
