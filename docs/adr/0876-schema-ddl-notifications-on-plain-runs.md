---
type: adr
area: surface
claim: 7fd84de255f3291aed7bc7446f826b4d4caa99bb
date: 2026-12-10
deciders: the maintainers
name: 0876-schema-ddl-notifications-on-plain-runs
status: accepted
tags:
  - notifications
  - ddl
  - result-metadata
  - clients
title: A schema statement that applies nothing reports its skip notification on a plain run
REFERENCES:
  - "[[adr/0363-query-notifications]]"
  - "[[adr/0402-zero-effect-write-notes]]"
---

# ADR-0876: A schema statement that applies nothing reports its skip notification on a plain run

## Context

`CREATE <index or constraint> ... IF NOT EXISTS` is a no-op when the schema
already holds an object that blocks it. Measured on a real Neo4j 2026.09
(Community) over every pairing of an existing object (range, text, point,
full-text, vector, lookup index; uniqueness constraint) and every create
kind, with the same name and with an equivalent object under another name
(400 cells):

- a skipped statement changes nothing and always reports one notification,
  `Neo.ClientNotification.Schema.IndexOrConstraintAlreadyExists`, severity
  `INFORMATION`. This includes the cross-kind case: `CREATE FULLTEXT INDEX
  x IF NOT EXISTS` over a uniqueness constraint `x` skips, and the
  notification names the constraint's backing `RANGE INDEX x`;
- `CREATE CONSTRAINT ... IF NOT EXISTS` over a name an *index* holds is not
  a skip: it fails.

Relate makes the same skip-or-fail decision in every comparable cell. It
differs in what the user sees: [ADR-0363](./0363-query-notifications.md)
decision 3 derives notifications only where a plan tree is built (`EXPLAIN`,
`PROFILE`), so a plain skipped `CREATE ... IF NOT EXISTS` returns an empty
notification list on every surface and the CLI prints only "changed
nothing". A user whose full-text index silently did not appear cannot learn
why; a later `SEARCH` fails with a bare wrong-index-type error. Separately,
the skip decision and its notification are written once for indexes and once
for constraints.

## Decision

1. **A schema statement that applies nothing reports its notification on a
   plain run.** A `CREATE` or `DROP` of an index or constraint that was
   skipped (`IF [NOT] EXISTS`) raises the same `00NA0`/`00NA1` notification
   its `EXPLAIN` derives, from the same gate verdicts. The derivation reads
   the catalog state the gate already decided on, so it runs only after a
   statement that applied no schema change; an applied statement pays
   nothing and reports none. This is an exception to ADR-0363 decision 3
   for schema statements only; every other plain statement keeps its empty
   list and the opt-in budget.
2. **Every surface carries it** wherever the plan-time list is carried:
   the CLI envelope, `json`, `jsonl`, `toon`, `table` and `markdown`
   outputs, Python, Bolt, HTTP, MCP and the wasm binding, with the same
   fields. `QueryResult::notifications()` documents the exception.
3. **One skip helper.** The skip-or-fail decision and its notification for
   indexes and constraints are one canonical helper that both create gates
   and the notification detector call, so the two cannot disagree.

## Consequences

- The reported case becomes visible: the skipped `CREATE FULLTEXT INDEX`
  says it was not created and names the existing object.
- A client that read an empty `notifications` list after a plain DDL
  statement now sees an entry when the statement was a no-op; the list stays
  empty for every other plain statement.
- The cost is one small catalog read on the skip path only.

## Alternatives considered

- **Keep ADR-0363 decision 3 as is** and document that a plain DDL skip is
  silent. Rejected: the statement class whose purpose is to change schema
  state is the one a user cannot verify from its result.
- **Emit notifications on every plain run.** Rejected: it spends the opt-in
  budget on the hot read/write path for a feature only schema statements
  need at run time.
- **Raise an error for a cross-kind name clash under `IF NOT EXISTS`.**
  Rejected: it contradicts the measured reference, which skips and says so.
