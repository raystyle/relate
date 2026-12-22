---
type: adr
area: surface
claim: 1937185de4cba752a41391d3dc8fe7fb475271a9
date: 2026-12-10
deciders: Relate maintainers
name: 0887-read-only-statement-scope-on-embedded-surfaces
status: accepted
tags:
  - access-mode
  - errors
  - python
  - transactions
title: A statement or transaction can be armed read-only on a writable embedded connection
REFERENCES:
  - "[[adr/0028-user-visible-transactions]]"
  - "[[adr/0136-read-only-open]]"
  - "[[adr/0480-one-access-flag-read-only-freshness]]"
  - "[[adr/0502-typed-c-abi-v2]]"
  - "[[adr/0692-statement-timeout]]"
  - "[[adr/0742-bolt-read-access-mode]]"
  - "[[adr/0816-wasm-per-call-read-only-execute]]"
  - "[[adr/0839-db-checkpoint-is-an-executable-standalone-call]]"
  - "[[adr/0880-one-default-result-cap-for-agent-facing-surfaces]]"
---

# ADR-0887: A statement or transaction can be armed read-only on a writable embedded connection

## Context

A host that stores user-supplied Cypher and runs it later needs one
guarantee: this statement may only read, on the handle the application
already holds for writing.

The engine already owns that rule. [ADR-0742](./0742-bolt-read-access-mode.md)
gave `Connection` an access mode; under `Read` the plan gate refuses, before
any work is done, every statement that would change the graph or the catalog,
keyed on the planner's write-attempt fact rather than the result's query type.
Bolt (`mode`), the Query API transaction routes (`accessMode`), the MCP
`read_cypher` tool and, per call, the WASM `execute` ([ADR-0816](./0816-wasm-per-call-read-only-execute.md))
expose it. Rust has the sticky `Connection::set_access_mode`.

The embedded Python module and the C ABI, and so every language client, do
not. They offer the open-level read-only handle ([ADR-0136](./0136-read-only-open.md)):
a separate handle on a snapshot frozen at open (or a tail of the log, [ADR-0480](./0480-one-access-flag-read-only-freshness.md)),
which a `.rl` bundle's live writer locks out altogether and which never shows
the writer's later commits to a stored query run "now"; and a statement timeout
([ADR-0692](./0692-statement-timeout.md)). A host there rebuilds the
guarantee from three parts: `EXPLAIN`, a check of the plan's query type, and a
transaction it always rolls back. The query type is the conservative
classification ADR-0742 rejected as a key (it counts a read-only `CALL { … }`
as a write), and the three-step form plans twice with a gap between check and
run.

## Decision

Ruled: decisions 1 to 6. Decision 6's row bound is the host's.

1. **One mechanism: the access mode.** No second classifier, no new error. A
   statement a read-armed connection refuses raises the ADR-0742 error
   (`Neo.ClientError.Statement.AccessMode`, GQLSTATUS `42N02`, never
   retryable) at admission, before any work. It is a different class from the
   read-only open's refusal (`WriteOnReadOnlyAccessDatabase`, `42N18`), which
   says the store is read-only.
2. **Arm narrows, never widens.** A per-statement or per-transaction read-only
   request moves a connection from `Write` to `Read` for its scope and restores
   the previous mode afterwards, whatever the outcome (the ADR-0816 rule,
   generalized). A connection already in `Read` stays there.
3. **Per-statement flag on every embedded surface.** Python:
   `execute(..., read_only=True)` on the connection and the cursor. Rust: the
   scoped arm-run-restore the engine already has becomes public. C ABI: a
   sticky `relate_conn_set_access_mode(conn, mode)` beside
   `relate_conn_set_statement_timeout`, with the clients wrapping it in a
   scoped helper each (ADR-0502 keeps clients on the C ABI). The spelling is
   `read_only` / `readOnly`, never the CLI's `--read-only` ([ADR-0480](./0480-one-access-flag-read-only-freshness.md) §8).
4. **A read-only transaction** where a surface has an explicit begin: Rust
   `begin` and the Python transaction entry gain `read_only`, which holds for
   the transaction until commit or rollback, as Bolt's `BEGIN` mode already
   does. A refused write fails the transaction like any statement error
   ([ADR-0028](./0028-user-visible-transactions.md)); the caller rolls back.
5. **Coverage is the gate's, not a new list.** The plan walk refuses a writing
   `CALL { … }` body and admits a reading one; refuses the writes-flagged
   built-ins (`db.ontology.*`, `db.createLabel`) and `db.checkpoint` ([ADR-0839](./0839-db-checkpoint-is-an-executable-standalone-call.md));
   refuses schema statements; `SHOW`, `EXPLAIN` of a read and reads in other
   namespaces run, while an `EXPLAIN` of a write is refused like the write.
   The mode is per connection, not per namespace.
6. **The untrusted-query contract is three knobs, one recipe.** Read-only
   (this ADR) plus a statement deadline (ADR-0692, already sticky on Python and
   the C ABI) plus a row bound. The documentation of each surface gets one
   recipe naming all three. The row bound is not decided here: ADR-0880's
   default applies to the agent-facing surfaces only.

## Rulings and open points

- **Transaction scope: yes.** The first change carries both the
  per-statement flag and the read-only transaction (decision 4).
- **C ABI: the sticky setter.** It matches the timeout setter and the
  namespace setter, and is the usual shape of a connection property in a C
  API. Each client wraps it in a scoped helper that restores the previous
  mode, so application code never holds the raw setter. A per-call options
  structure stays possible if one arrives for other reasons.
- **No file-read policy and no engine row bound.** The contract does not
  need either. Read-only guarantees the statement cannot change the store;
  a read that opens host files or returns many rows is the host's concern,
  as it is for any embedded query. Decision 6's row bound is the host's own
  (`LIMIT`, or how it consumes the result); ADR-0880's default stays on the
  agent-facing surfaces only.
- **Ruled:** decision 5. Coverage is the existing plan gate, unchanged; no
  second list.

## Alternatives considered

- **Keep classifying in the host** (`EXPLAIN` + query type + rollback).
  Rejected: wrong key, two plans, and the guarantee lives in every host.
- **A transaction-only flag.** Rejected: a host runs single statements, and
  every statement would pay a begin and a rollback.
- **A second read-only handle.** Rejected: it is a snapshot, not the
  writer's current data, and a bundle's writer locks it out (ADR-0136); the
  open-level read-only stays for a process that must never write, a different
  guarantee.
- **A settable connection property in Python.** Rejected as the primary
  form: a mode that persists is one a caller forgets to restore. The
  per-statement flag cannot leak.

## Consequences

- A writable application runs stored user queries with the engine's own
  refusal, planned once, on every embedded surface and client.
- Additive everywhere: absent means today's behaviour.
- Each surface's spec, description, example and client reference list the flag
  in the change that adds it; the C ABI header and its vendored copies move
  together.
