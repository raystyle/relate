---
type: adr
area: surface
claim: 05c543a8d02ac8f69f845466f7b15aed6434e4b2
date: 2026-12-08
deciders: Relate maintainers
name: 0816-wasm-per-call-read-only-execute
status: accepted
tags:
  - errors
  - transactions
  - wasm
title: The WASM execute takes per-call options, and readOnly arms the read access mode for one statement
REFERENCES:
  - "[[adr/0028-user-visible-transactions]]"
  - "[[adr/0742-bolt-read-access-mode]]"
---

# 0816: The WASM execute takes per-call options, and readOnly arms the read access mode for one statement

## Context

A `RelateDb` fixes read-only for the lifetime of the handle (`new
RelateDb(readOnly)`, `RelateDb.open(uri, readOnly)`). A host that shares
one writable handle with the application it sits in — a devtools panel in
the application's page — cannot run a single statement read-only: a second,
read-only handle on the same stored graph is not available while the
application holds the exclusive one. The only guard left is refusing a
statement by reading its text, which cannot classify a statement built from
parameters, a `CALL` procedure or a multi-clause query.

The engine already answers the question without reading text.
[ADR-0742](./0742-bolt-read-access-mode.md) gave `Connection` a per-request
access mode: under `Read` the plan gate refuses every statement that would
change the graph or the catalog before any work is done, keyed on the
planner's write-attempt fact rather than the result's query type. Bolt, the
Query API and the CLI hand it over per request; the WASM surface does not
expose it.

## Decision

1. **`execute` takes a third, optional `options` argument**:
   `execute(query, paramsJson, options?)`. `options` is an object with one
   key, `readOnly` (boolean). The key set is closed: an unknown key or a
   wrong type is an `error` in the envelope and the statement does not run,
   so a misspelt key never leaves the writable default in force. `undefined`
   and `null` mean no options.
2. **`readOnly: true` arms `AccessMode::Read` for that call alone.** A
   statement that would write is refused by the engine's plan gate as an
   `error` in the envelope — empty `stats`, no rows, the AccessMode text —
   exactly what a read-only handle's refusal looks like, and the data is
   untouched. The connection's previous access mode is restored afterwards
   whatever the outcome. `readOnly: false` or absence leaves the
   connection's mode as it is, so the option can narrow a call, never widen
   a connection that is already read.
3. **The decode and the arm-run-restore live in the engine**, as
   `relate::execute_wire_with_options` (the WASM `execute` is that
   function, as it was `execute_wire`), so a binding gains the option by
   passing JSON text and no surface re-implements the restore.
   `Connection::access_mode()` is the getter the restore reads.
4. **Scope is `execute`.** `executeScript` and `classify` keep their
   signatures; the same option on them is a follow-up if a host asks.

## Alternatives considered

- **A sibling `executeReadOnly`.** Two entry points for one statement run,
  and a second place every later per-call option (a statement budget) would
  have to be mirrored. Rejected: an options object extends without a new
  method per knob.
- **A positional `readOnly` boolean on `execute`.** Opaque at the call site
  (`execute(q, null, true)`) and no room for the next option. Rejected.
- **Expose "would this statement write?" as a check, then run.** A
  check-then-run pair is two plans and leaves a gap between the answer and
  the run; the arm-and-run form refuses in the same plan that would have
  executed. Rejected for this decision; the planner fact stays reachable
  through the access mode.
- **Open a second read-only handle on the same store.** The stored graph's
  handle is exclusive by design. Rejected.

## Consequences

- A host can promise that its own statements never write, whatever handle
  it was handed.
- `execute`'s TypeScript signature gains an optional parameter; existing
  two-argument calls are unchanged.
- Inside an explicit transaction a refused write fails the transaction
  like any statement error ([ADR-0028](./0028-user-visible-transactions.md)):
  the caller rolls back. A host that must not disturb a transaction it does
  not own runs its read-only statements outside it.
- The refusal reuses ADR-0742's gate, so a read-only `CALL { … }` runs and a
  writing one is refused regardless of the query type the envelope would
  report.
- Other surfaces that can expose a per-call mode (Python, the C ABI and the
  clients over it) are separate changes, each against its own spec.
