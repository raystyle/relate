---
type: adr
area: engine
claim: 45d68a2b1bf4de1b4d813fcb020ef3383dbbccb7
date: 2026-12-03
deciders: Relate maintainers
name: 0771-zero-row-concluding-call-signature-columns
status: accepted
tags:
  - procedure-call
  - result-header
  - semantics
title: A zero-row standalone CALL answers its signature columns
REFERENCES:
  - "[[adr/0195-result-envelope-mode]]"
  - "[[adr/0210-call-in-transactions-batching]]"
  - "[[adr/0224-result-column-types]]"
  - "[[adr/0343-shared-result-header]]"
---

# ADR-0771: A zero-row standalone CALL answers its signature columns

## Context

A statement concluding with a procedure `CALL` and no `RETURN` answered
its result columns from the first produced row's visible keys
([ADR-0210](./0210-call-in-transactions-batching.md)'s concluding-CALL
helper, `concluding_call_columns`): a call that produced no rows answered
no columns. `CALL db.labels()` on a fresh store therefore returned an
empty column list — the Python DB-API `cursor.description` read `None`,
the CLI envelope printed `"columns": []` — while the same statement with
`YIELD … RETURN` answered `['label']`, and the standalone call answered
it too once a row existed (reported in
[gh #1194](https://github.com/relatedb/relate/issues/1194)).

Every other concluding arm already had a row-independent column source: a
concluding `RETURN *` expands the declared scope (`star_scope_names`), a
concluding `CALL { … }` projects the body's exported columns, and the
envelope's own contract promises the column list present even when there
are no rows (`docs/api/cli/spec.md`). The standalone procedure call was
the one arm that built its header from rows.

The signature is the natural source, and the engine already resolves it:
every executed `CALL` builds its composition from the resolved yield
tail — the producer's declared default columns (the registry table for
built-ins, the stored registration's `yield_names` for registered
procedures, the divert's own signature for the diverted families) plus
the explicit items' alias-else-name fold — in
`ComposeSource::new`'s `resolved` table. That table exists even when the
composition answers no rows; it was simply discarded.

## Decision

1. **A terminal row-producing call whose composition answers no rows
   carries its resolved yield names out as its result.** `exec_call_clause`
   already answers the terminal void call's empty unit result on the
   `CallClauseOut::Ran { result }` seam; a terminal call whose composed
   rows are empty now answers its `ComposeSource`'s resolved effective
   names (`resolved_names()`) over zero rows on the same seam. The part's
   concluding result is then the call's own — the zero-row spelling of
   the rows-present answer: the same names, in the same resolution
   order, a composed row would have carried.

2. **One resolution, no re-derivation.** The columns come from the
   resolution the dispatch already built — never a second name
   resolution over the clause after execution. The dispatch's own
   precedence therefore holds by construction: a registered namesake of
   a divertable name answers the divert's columns (execution resolves
   the divert before any registered lookup), a registered procedure
   shadows its built-in namesake on the generic path, a bare or starred
   yield tail answers the producer's declared defaults.

3. **Everything else is unchanged.** A terminal void call still answers
   the empty unit result (it wins before the zero-row arm); a part whose
   rows exist still answers the first row's visible keys, unsorted
   (historical behavior) — `concluding_call_columns` itself is
   untouched.

## Consequences

- `CALL db.labels()`, `CALL db.relationshipTypes()` and
  `CALL db.propertyKeys()` on a fresh store answer
  `label` / `relationshipType` / `propertyKey` with no rows, on every
  surface that reads the shared result header
  ([ADR-0343](./0343-shared-result-header.md)): the Rust
  `ResultHeader`, Python `Cursor.description`, the CLI envelope, Bolt
  and HTTP.
- Agents and tools that read the column list to learn a procedure's
  output shape get the same answer on a fresh store as on a populated
  one; an empty column list keeps meaning "this procedure returns
  nothing" (a void call), never "no rows yet".
- The optional-call pad row (a zero-production `OPTIONAL CALL` over
  input rows) still carries only the scope names, not the resolved
  yield names as nulls — pre-existing shape, unchanged here.
