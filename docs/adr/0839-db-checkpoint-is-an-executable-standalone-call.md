---
type: adr
area: engine
claim: f03b8867667a22192a78b7bc5f66324daa2e3b30
name: 0839-db-checkpoint-is-an-executable-standalone-call
status: accepted
tags:
  - procedures
  - durability
title: 0839 — `db.checkpoint()` is an executable standalone call
REFERENCES:
  - "[[adr/0557-drop-server-only-procedures]]"
  - "[[adr/0041-timed-checkpoint]]"
---

# 0839 — `db.checkpoint()` is an executable standalone call

## Context

[ADR-0557](./0557-drop-server-only-procedures.md) kept `db.checkpoint` in
`SHOW PROCEDURES` as an embedded-relevant row that "becomes executable next",
and until now it stayed catalog-only: the catalogue advertised a call that
failed with `ProcedureNotFound`. A client of a served store (HTTP, Bolt, MCP)
has no other way to force a checkpoint, so on a markdown or Parquet store the
files lag the graph by up to the checkpoint timer
([ADR-0041](./0041-timed-checkpoint.md)).

## Decision

`CALL db.checkpoint()` runs the same explicit checkpoint as
`Database::checkpoint` and yields `success :: BOOLEAN, message :: STRING`.
The checkpoint is a store-level act, so the facade performs it when the
statement is dispatched; the executor only answers the row.

The call is admitted only where it means what it says:

- **As the whole statement** (an optional `YIELD` allowed). Inside a larger
  query the rows could not wait for a checkpoint the statement does not own.
- **Outside an explicit transaction.** A checkpoint cannot publish an
  uncommitted overlay.
- **Not under the READ access mode.** The call writes the store's files.

A read-only or follower handle refuses it with the error
`Database::checkpoint` returns. `EXPLAIN` plans the call without running it.
An in-memory store answers like any checkpoint there (recycle only).

## Alternatives considered

- **Drop the row from `SHOW PROCEDURES`.** Rejected:
  [ADR-0557](./0557-drop-server-only-procedures.md) already chose to make
  it executable, and it would leave served clients without any way to force
  durability.
- **Run the checkpoint inside the executor.** Rejected: the executor holds
  no store handle by design; the checkpoint path belongs to the facade.

## Consequences

- The signature carries a files-write flag, apart from the graph-write
  flag: the statement's query type is a write, so a read-classified surface
  gate (the MCP read tool) refuses it, as does the READ access mode, while
  the statement's graph-effect fact stays false (no "changed nothing" note).
- Any client allowed to run statements can trigger a checkpoint, so a
  served store's cost bound is the same as for any write: authentication,
  `--read-only`, and the READ access mode (which refuses the call). The
  checkpoint serializes with other checkpoints and is not bounded by a
  statement budget.
- The catalogue row is truthful: listed, executable, with the declared
  columns.
- The other rows ADR-0557 names as embedded-relevant stay catalog-only until
  their own decision.
