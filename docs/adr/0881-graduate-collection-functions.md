---
type: adr
area: cypher
claim: 4ad78f097fc05c67434472141cfd5392719bdf7f
date: 2026-12-10
name: 0881-graduate-collection-functions
status: accepted
tags:
  - dialect
  - functions
title: Graduate coll.zip and the coll.has* functions into the default dialect
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0497-catalogue-corpus-alignment]]"
  - "[[adr/0756-hidden-preview-rows]]"
  - "[[adr/0873-graduate-gql-stddev-spellings]]"
---

# ADR-0881: Graduate coll.zip and the coll.has* functions into the default dialect

## Context

[ADR-0497](./0497-catalogue-corpus-alignment.md) held four collection
functions back behind name-admission gates because no reference release
shipped them. `coll.zip` sat behind the listed `coll-zip` row, and the
`coll.hasAnyOf`, `coll.hasAllOf` and `coll.hasNoneOf` family behind the
`coll-has` row, which [ADR-0756](./0756-hidden-preview-rows.md) later hid
so that no preview source could name it. [ADR-0497](./0497-catalogue-corpus-alignment.md)
recorded each gate as temporary by construction: the row and its gate are
deleted when the feature ships in a reference release.

The reference release 2026.11.0 ships all four. Its changelog lists them,
its Cypher manual documents them as Cypher 25 functions, and a live server
of that release answers them and lists a `SHOW FUNCTIONS` row for each.
The engine has carried the full implementation the whole time, so the
gates now hide finished functions the reference product exposes.

A probe of that server pins the contract the engine already follows:

- **Arity and types.** `coll.zip` takes two or more lists; `coll.hasAnyOf`,
  `coll.hasAllOf` and `coll.hasNoneOf` take exactly two. A wrong count is
  the argument-count error; a non-list argument is a data-exception type
  error naming the argument's index.
- **Null.** A null list argument makes the result null. A null element is
  an unknown value in the three-valued membership: `coll.hasAnyOf` is true
  when any other element matches and null otherwise, `coll.hasAllOf` is
  false when any non-null element is missing and null when only a null
  leaves a match unknown, and `coll.hasNoneOf` mirrors `coll.hasAnyOf`.
  The empty cases are decided: no intersection with an empty list, and an
  empty subset is contained by every list.
- **Equality.** Membership uses Cypher's equality: `1` matches `1.0`,
  nested lists and maps compare by value, `NaN` matches nothing, a date
  does not match a datetime, and string comparison is case-sensitive.
- **Zip shape.** `coll.zip` pads shorter lists with null to the length of
  the longest input and returns an empty list for two empty lists.
- **Catalogue.** The four rows are built-in, category `List`, with the
  released signature, description and argument descriptions.

## Decision

Graduate all four functions: delete the `coll-zip` and `coll-has` registry
rows and the four name-admission entries. `coll.zip`, `coll.hasAnyOf`,
`coll.hasAllOf` and `coll.hasNoneOf` are default dialect, callable in any
casing and listed by `SHOW FUNCTIONS` with no opt-in, and their catalogue
rows carry the released text verbatim, argument names included.

This completes the graduation shape [ADR-0371](./0371-preview-feature-gating.md)
fixed and [ADR-0873](./0873-graduate-gql-stddev-spellings.md) exercised
last: an ungated feature has no row. It reverses [ADR-0497](./0497-catalogue-corpus-alignment.md)
§3 and §5.2 for these names and ends the hidden state [ADR-0756](./0756-hidden-preview-rows.md)
gave the `coll-has` row, which was only ever a stand-in until a release
shipped the functions.

The name-admission gate class itself stays recorded, with an empty table,
so a function a later approved proposal adds ahead of a reference release
has a place to wait. Retiring the empty machinery is a separate change.

## Alternatives considered

- **Keep `coll-zip` as an accepted no-op name.** Rejected: an opt-in that
  toggles nothing teaches a dead switch, and every preview name is a
  promise that something stays gated.
- **Keep the gates until the engine's argument-order handling matches the
  reference exactly.** Rejected: the difference is narrow (see
  Consequences), the functions are otherwise pinned to the probe, and
  withholding them leaves the engine behind the product it mirrors.
- **Retire the name-admission machinery in the same change.** Rejected:
  the preview set is threaded through the boolean-position and static-type
  checks and through public validation entry points, so the removal is its
  own change and does not need to block the functions.

## Consequences

- A `relate.yaml` `preview:` list, a `RELATE_PREVIEW` value or a
  `--preview` flag naming `coll-zip` now fails the open as an unknown
  feature, like any other unregistered name. `coll-has` already failed it.
- The default `SHOW FUNCTIONS` listing gains the three `coll.has*` rows,
  and `coll.zip` loses its gate, so the listing matches the reference
  release for these four names.
- The reference rejects a statically known non-list argument at compile
  time even when another argument is null, while it answers null for a
  null argument whose sibling's type is known only per row. The engine
  decides per row: `coll.zip` type-checks every argument before it
  propagates a null, and the `coll.has*` family checks left to right. The
  two agree except where a null argument sits beside a wrong-typed
  argument that is not a literal.
- The name-admission table is empty, and its admission walk and listing
  filter pass every name until a later proposal needs them or a later
  change retires them.
