---
type: adr
area: cypher
claim: 98da39498106bbe9ef3df57ab93156fc9bfaa12f
date: 2026-12-14
name: 0922-graduate-chronological-comparisons
status: accepted
tags:
  - dialect
title: Graduate the chronological comparison operators into the default dialect
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0467-preview-gates-chronological-and-complex-search]]"
  - "[[adr/0756-hidden-preview-rows]]"
  - "[[adr/0881-graduate-collection-functions]]"
---

# ADR-0922: Graduate the chronological comparison operators into the default dialect

## Context

[ADR-0467](./0467-preview-gates-chronological-and-complex-search.md) decision 1
registered the `chronological-comparisons` row in the
[ADR-0371](./0371-preview-feature-gating.md) preview registry and gated
Cypher 25's four temporal comparison operators
(`a IS [NOT] BEFORE | AFTER | SAME INSTANT | SAME REPRESENTATION b`)
behind the front's AST-detector loop, because the gate mirrored a
configuration switch the reference product then carried: the operators
parsed ungated, so the switch's off side could not be expressed.
[ADR-0756](./0756-hidden-preview-rows.md) later hid the row, and the
reopening restored it as a listed row with the semantics completed:
`Duration` excluded from all four operators, plain/`RANGE` `USING INDEX`
hint agreement, aggregation and `ORDER BY` traversal, and structural
text rendering.

The reference release 2026.11.0 ships the operators as plain Cypher 25:
its release notes list the four operators and their `IS NOT` forms under
the Cypher 25 language section, and the current Cypher manual documents
them as the chronological comparison operators with no configuration
toggle. The switch the gate mirrored no longer exists in the reference
dialect — every reference session answers the operators with no opt-in.

The engine has carried the full implementation the whole time: the
parser recognizes the spellings contextually after `IS`, lowering lands
on the one `ChronoCompare` expression, the executor answers the operator
matrix, and the index-hint and aggregation surfaces agree with the scan
paths. The gate now hides finished reference-dialect syntax.

## Decision

Graduate the operators: delete the `chronological-comparisons` registry
row and its `DetectorKind::Chronological` detector arm. The four
operators — binary predicates and the simple-`CASE` `WHEN IS …` prefix
form alike — are default dialect: they parse, validate, plan and run
with no opt-in in any preview source.

This is the graduation shape [ADR-0371](./0371-preview-feature-gating.md)
fixed — an ungated feature has no row — reversing
[ADR-0467](./0467-preview-gates-chronological-and-complex-search.md)
decision 1 only. The registry loses one listed row; nothing else in the
gating machinery moves, and the two closed-side test binaries collapse
into the ungated temporal suites that already cover both sides.

## Alternatives considered

- **Keep the row until the dialect floor itself carries the operators.**
  Rejected: the floor is the openCypher TCK, which will not adopt a
  Cypher 25 spelling; the preview registry's purpose is to track the
  reference dialect, whose 2026.11 release ships the operators ungated.
- **Keep the row as an accepted no-op name.** Rejected: an opt-in that
  toggles nothing teaches a dead switch, and every preview name is a
  promise that something stays gated.
- **Default-enable the row instead of deleting it.** Rejected: a registry
  row that defaults on is parallel state over the same fact — the
  registry is the list of gated features.

## Consequences

- A `relate.yaml` `preview:` list, a `RELATE_PREVIEW` value or a
  `--preview` flag naming `chronological-comparisons` now fails the open
  as an unknown feature, like any other unregistered name — a loud
  signal to any script still setting it, not a silent ignore; the fix is
  to drop the name.
- The default dialect gains the four operators with the semantics the
  reopening completed: same-family temporal instants compare by instant
  or representation, mixed families and non-temporals answer `null` for
  `BEFORE`/`AFTER` and `false` for the `SAME` forms (`Duration` excluded
  the same way), and `NOT` inverts exactly the non-null answers.
- The registry drops from twelve listed rows to eleven; the CLI spec's
  `RELATE_PREVIEW` row, the Cypher syntax reference and the agent-safety
  gate list ship in the same change.
- [ADR-0467](./0467-preview-gates-chronological-and-complex-search.md)
  is now superseded in full: its other row graduated earlier per
  [ADR-0678](./0678-search-complex-patterns-and-entity-constrained-window.md).
