---
type: adr
area: cypher
claim: 3b67664389da6a66dcd3bd457e634d00554eb9e0
name: 0873-graduate-gql-stddev-spellings
status: accepted
tags:
  - dialect
  - functions
title: Graduate the GQL `stddev_samp`/`stddev_pop` spellings into the default dialect
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0497-catalogue-corpus-alignment]]"
  - "[[adr/0533-graduate-gql-for-from-preview]]"
  - "[[adr/0756-hidden-preview-rows]]"
---

# ADR-0873: Graduate the GQL `stddev_samp`/`stddev_pop` spellings into the default dialect

## Context

The approved GQL function-alias proposal adds snake_case spellings for a
set of built-in functions. Every alias but two is default dialect: the
aggregate spellings `collect_list`, `stdev_samp`, `stdev_pop`,
`percentile_cont`, `percentile_disc` and the scalar ones (`ln`,
`ceiling`, `path_length`, `duration_between`, the temporal constructors)
are callable and `SHOW FUNCTIONS`-listed with no opt-in.

The remaining two, the GQL standard spellings `stddev_samp` and
`stddev_pop`, were held back by
[ADR-0497](./0497-catalogue-corpus-alignment.md) §5.1 behind a
name-admission gate, `gql-stddev-aliases`, because the reference catalogue
lists only the `stdev_*` pair and no reference release registers the
`stddev_*` spellings. [ADR-0756](./0756-hidden-preview-rows.md) then hid
that row, so the spellings answer as unknown functions in every build.

The engine has carried the full implementation the whole time: both
spellings are rows of the one aggregate alias table, lowering onto
`stDev`/`stDevP`, with catalogue metadata of their own. The gate hides a
finished, approved feature that GQL users write first — the GQL standard
names the set functions `STDDEV_SAMP` and `STDDEV_POP` — and that the
`stdev_*` spellings only approximate.

## Decision

Graduate the pair: delete the `gql-stddev-aliases` registry row and its
two name-admission entries. `stddev_samp` and `stddev_pop` are default
dialect, aliases of `stDev` and `stDevP` with the `DISTINCT`/`ALL` set
quantifiers, callable in any casing and listed by `SHOW FUNCTIONS` as
`Aggregating` rows carrying the same description and argument metadata
as the `stdev_*` pair they mirror.

This reverses [ADR-0497](./0497-catalogue-corpus-alignment.md) §5.1's
gate decision only. Its other rules — the name-gate class, the disabled
form of a gated name, the `coll.*` rows — are unchanged, and the
registry's graduation shape is
[ADR-0371](./0371-preview-feature-gating.md)'s, first exercised by
[ADR-0533](./0533-graduate-gql-for-from-preview.md): an ungated feature
has no row.

## Alternatives considered

- **Keep the gate until a reference release registers the spellings.**
  Rejected: the alias set is approved and implemented; waiting withholds
  the standard spelling for no behavioral reason, and the only
  difference it guards is two catalogue rows.
- **Make the spellings callable but unlisted** (the engine-only
  admission class). Rejected: they are not engine-only — they are
  approved dialect names, and a callable name `SHOW FUNCTIONS` does not
  list breaks the catalogue's discovery contract.
- **Un-hide the row as a listed preview opt-in.** Rejected: the feature
  is finished; an opt-in adds a toggle with nothing left to stabilize.

## Consequences

- The default catalogue lists two rows the reference catalogue does not
  yet carry, so a whole-catalogue `SHOW FUNCTIONS` listing differs from
  the reference by exactly `stddev_pop` and `stddev_samp` until a
  reference release registers them.
- A name-carrier value naming `gql-stddev-aliases` already failed the
  open as unknown (the row was hidden); nothing changes for it.
- The name-admission table drops to the `coll.*` family; the preview
  registry loses one hidden row.

## Later references

- [ADR-0918](./0918-deprecate-misspelled-stdev-aggregate-aliases.md): the
  spellings this ADR graduated become the replacements the misspelled
  legacy pair (`stdev_pop`/`stdev_samp`) is deprecated onto — the
  graduation itself is unchanged.
