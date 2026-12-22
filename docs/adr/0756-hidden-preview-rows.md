---
type: adr
area: cypher
claim: 31120d5127eedd8f35491cc712650b91e7e4b2a8
name: 0756-hidden-preview-rows
status: accepted
tags:
  - dialect
title: Hidden preview rows — opt-in names no source can name
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0379-hybrid-search-combine]]"
  - "[[adr/0388-graph-type-trio-optional-properties-default-values-implied-labels]]"
  - "[[adr/0497-catalogue-corpus-alignment]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0881-graduate-collection-functions]]"
  - "[[adr/0922-graduate-chronological-comparisons]]"
---

# ADR-0756: Hidden preview rows — opt-in names no source can name

## Context

[ADR-0371](./0371-preview-feature-gating.md)'s registry makes every row togglable the
same way: its kebab-case name resolves through the three additive carriers
([ADR-0719](./0719-store-committed-config-file.md) — the environment variable, the
store-committed `relate.yaml` `preview:` list, the typed open option), the
unknown-name failure lists every registered name, and a gated construct
invoked while off fails with the authored `preview feature '<name>' is not
enabled: set RELATE_PREVIEW=<name>` error, which teaches the name.

Some gated constructs must stop being togglable at all while their gates
stay in place: no end user may enable them, and no surface may teach their
opt-in names — the same rows must be able to reopen (unhidden, or
graduated per [ADR-0371](./0371-preview-feature-gating.md)'s scope policy) rather than be deleted.
[ADR-0371](./0371-preview-feature-gating.md)'s two states — a listed row, and a row deleted at
graduation — cannot express that middle state: deleting the row deletes the
gate with it (the construct would parse and run ungated), and a listed row
is by definition nameable.

[ADR-0497](./0497-catalogue-corpus-alignment.md)'s name gates already solved the visibility half for one gate
class: a gated function name's disabled form is the ordinary
`UnknownFunction` rejection, because "a name that must not exist cannot be
named in an error without advertising it". The same reasoning applies to an
opt-in name: a scope that must not be seen cannot appear in a known-names
list, a `SHOW SETTINGS` provenance row, or a disabled-construct error
without teaching it.

## Decision

The registry gains a third per-row state beside listed and deleted:
**hidden**.

- **Name resolution** (the one seam every carrier resolves through,
  [ADR-0719](./0719-store-committed-config-file.md)): a hidden row's kebab-case name does not resolve.
  `RELATE_PREVIEW`, the store-committed `relate.yaml` `preview:` list, the
  CLI `--preview` flag, the wasm and Python preview parameters — each fails
  closed naming the name as unknown, exactly as a typo does, and the
  fail-closed known-names list renders listed rows only, so no error,
  listing or help text teaches a hidden name. `SHOW SETTINGS` reports
  enabled features only, and no name carrier can enable a hidden one, so
  no provenance row can appear for it.
- **The gates stay.** A hidden row keeps its variant, its table row and
  every gate site — the detectors, the graph-type admission walk, the
  name-admission table and the executor's stored-state gates all keep
  checking it, and the check fails closed because no carrier can turn it
  on. Un-hiding a row is the reopening: one row edit, no gate rewrite.
- **The closed-gate error stops teaching.** A hidden row's gated construct
  fails with the row's own authored sentence — naming the construct ("the
  `COMBINE` search source is not supported"), never the row's name and
  never the opt-in spelling. [ADR-0497](./0497-catalogue-corpus-alignment.md)'s name-gate rows need no
  sentence of their own: their disabled form is already the ordinary
  unknown-function rejection, which advertises nothing.
- **The typed fixture constructor still carries hidden rows**
  (`PreviewFeatures::with_feature`): it is not a carrier — it builds a set
  in code, from the registry's own variants, and it is how the enabled-path
  tests keep every hidden row's gate, detector and behavior verified for
  the reopening. No name-resolved source can produce such a set.

The set of hidden rows is release state, not record: it lives in the
registry (`relate/relate-core/src/preview.rs`), changes by row edits in
their own changes, and is deliberately not enumerated here — a public
record that listed the hidden names would teach them.

## Alternatives considered

- **Delete the rows and their gates ([ADR-0371](./0371-preview-feature-gating.md)'s graduation shape,
  ahead of graduation).** Rejected: the gate is what makes the construct
  fail closed — deleting it lets the construct parse and run, which is the
  opposite of the requirement — and re-adding the row, the gate sites and
  the detectors later is a rewrite, not a reopening.
- **Keep the rows listed and rely on documentation not to mention them.**
  Rejected: a listed name resolves through every carrier; the opt-in would
  keep working, and every fail-closed listing would keep teaching it.
- **A fourth carrier that enables hidden rows for testing.** Rejected: a
  carrier is a name-resolved surface by definition ([ADR-0719](./0719-store-committed-config-file.md));
  the typed constructor the fixtures already use needs no new surface and
  resolves no names.

## Consequences

- A store that carries a now-hidden name in `RELATE_PREVIEW` or its
  committed `relate.yaml` `preview:` list fails `Database::open` with the
  ordinary unknown-name failure naming the known (listed) names — the
  migration is to remove the name.
- The hidden rows' gated constructs fail closed with plain authored
  sentences; the gated function names answer as unknown functions, listed
  by no catalogue.
- The enabled-path suites for hidden constructs keep running, on sets
  built from the registry's variants — a reopening un-hides rows whose
  behavior never went untested.
- A hidden row that later graduates deletes its row and gates per
  [ADR-0371](./0371-preview-feature-gating.md); one that reopens as a preview row drops the `hidden`
  slot — its closed form reverts to the authored opt-in error, and its
  name resolves again.

## Later references

[ADR-0881](./0881-graduate-collection-functions.md) graduates the hidden
`coll-has` row with its listed sibling `coll-zip`: the collection
functions are default dialect and both rows are deleted. The hidden state
and its other rows are unchanged.

[ADR-0922](./0922-graduate-chronological-comparisons.md) graduates the
`chronological-comparisons` row this ADR hid until its reopening: the
temporal comparison operators are default dialect and the row is
deleted, never to return to the hidden state. The hidden state and its
remaining rows are unchanged.
