---
type: adr
area: engine
claim: 526e49386cde43b04b8a80712a0a63807cc87834
date: 2026-11-30
deciders: Relate maintainers
name: 0742-bolt-read-access-mode
status: proposed
tags:
  - bolt
  - errors
  - http
  - transactions
title: READ access mode refuses writes at the engine's plan gate
REFERENCES:
  - "[[adr/0110-bolt-connection-query-governance]]"
  - "[[adr/0162-query-type-on-result-and-bolt]]"
  - "[[adr/0237-query-api-tx-routes]]"
  - "[[adr/0342-bolt-request-fields-fail-malformed]]"
  - "[[adr/0402-zero-effect-write-notes]]"
  - "[[adr/0502-typed-c-abi-v2]]"
  - "[[adr/0692-statement-timeout]]"
---

# 0742: READ access mode refuses writes at the engine's plan gate

## Context

Bolt's `BEGIN` and auto-commit `RUN` extras carry a transaction access mode
(`mode: "r" | "w"`, Bolt 3+). Relate read none of it: a write committed
inside `session.execute_read(...)` and inside a READ-mode session, where
Neo4j answers `Neo.ClientError.Statement.AccessMode` and writes nothing.
Drivers rely on READ mode as the guarantee that a reader cannot change the
graph.

The Query API v2 tx routes ([ADR-0237](./0237-query-api-tx-routes.md))
already honor their `accessMode` body key — by classifying each statement
through an `EXPLAIN` plan at the surface and answering a surface-authored
rejection. That check plans every statement twice, lives on one surface,
and the same request arriving over Bolt got no check at all.

## Decision

1. **The engine owns the rule.** `Connection` carries an access mode
   (`Read`/`Write`, default `Write`) a surface sets per request, exactly
   the way [ADR-0692](./0692-statement-timeout.md) resolves a statement
   budget. The compile-time plan gate refuses, while the mode is `Read`,
   every statement that would change the graph or the catalog — before
   any work is done, `EXPLAIN`/`PROFILE`-wrapped included. The key is the
   statement's one **write-attempt fact** ([ADR-0402](./0402-zero-effect-write-notes.md)
   Decision 2, the executor's `plan_mutates_store`), never the query
   type: the [ADR-0162](./0162-query-type-on-result-and-bolt.md)
   classifier counts a read-only top-level `CALL { … }` and any
   store-registered procedure call as writes (conservative — the
   namespace gates' question), so keying on it would refuse reads. The
   fact walks the whole plan answering for each clause — a read-only
   subquery body admits, a writing one does not, a bare `LOAD CSV` is a
   file read, and the dynamic-label/type compat writers are refused as
   the write clauses the front end rewrites them into — and answers
   `CALL`s through the effect question: only a writes-flagged built-in
   (the ontology family, `db.createLabel`) writes; a registered
   procedure is a static row table.
2. **The refusal is a typed error with Neo4j's code**: the
   `Neo.ClientError.Statement.AccessMode` row, GQLSTATUS `42N02`, never
   retryable, message `Writing in read access mode not allowed. Attempted
   write to <database>` — classified once through the engine's one error
   classification ([ADR-0502](./0502-typed-c-abi-v2.md) §2), so Bolt's
   FAILURE, HTTP's envelope and the bindings render it without tables of
   their own. Like its `42N17`/`42N18` gate siblings it is a
   pre-execution refusal: Bolt's RUN itself fails, nothing streams.
3. **Bolt reads the extra** through the request-field decoders
   ([ADR-0342](./0342-bolt-request-fields-fail-malformed.md)): `mode`
   accepts `"r"`/`"w"`, defaults to `"w"` when absent or null, and any
   other shape or spelling fails the request as malformed (the
   `tx_timeout` precedent). A BEGIN's mode belongs to its transaction — a
   well-formed mode on a RUN inside it is ignored; a malformed one still
   fails the RUN. An auto-commit RUN's mode covers that statement alone.
   COMMIT, ROLLBACK and RESET end a transaction's mode.
4. **The Query API's own check stays for now.** Migrating it onto the
   engine gate changes its observable rejection (status and message); that
   is a follow-up of its own. The engine gate is the canonical home from
   here on.

## Alternatives considered

- **Classify at each surface (the tx-route shape, everywhere)** — rejected:
  every surface re-implements the same policy, and the classification needs
  a plan, so each statement would plan twice.
- **Refuse at execution (the write engine rejects a Read-mode connection)**
  — rejected: a statement that plans as `rw` (`CREATE … RETURN`) would
  begin executing before being refused; the plan gate is total and rides
  the full-descent walk the engine already owns.
- **Key the gate on the query type** — rejected: the classifier's
  conservative namespace rules count a read-only top-level `CALL { … }`
  and any registered procedure call as writes, so a read-mode session
  would refuse reads.

## Consequences

- Statements that previously committed in READ mode now fail — that is the
  fix. A driver's `execute_read` callback sees a `ClientError`, which its
  retry policy does not retry.
- The embedded Rust API gains `Connection::set_access_mode` (additive);
  the other bindings take it when a caller needs it.
- READ mode changes nothing else: row caps, streaming, bookmarks and the
  WRITE path are untouched.

## Not decided here

- Whether Neo4j also refuses schema commands in READ access mode under
  this exact code is not probed on a live server here; this ADR refuses
  them, matching the Query API v2 contract's own wording.
- What Neo4j's own access-mode check does with a read-only top-level
  `CALL { … }` is not probed here either; this ADR admits it (the
  mutation-fact key), because refusing a read-only subquery would break
  driver `execute_read` blocks that legitimately use subqueries.

## Later references

- [ADR-0820](./0820-call-subquery-classified-by-body.md): a top-level `CALL { … }` is now classified by its body (read-only body → `r`; `IN TRANSACTIONS` stays a write), superseding the outright write classification this record describes.
