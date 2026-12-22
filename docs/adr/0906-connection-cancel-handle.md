---
type: adr
area: surface
claim: d20a27e8de515af9c16591329c787ce66df05761
date: 2026-12-11
deciders: Relate maintainers
name: 0906-connection-cancel-handle
status: accepted
tags:
  - c-abi
  - cancellation
  - embedded
title: a connection hands out a cancel handle that ends its running statement from another thread
REFERENCES:
  - "[[adr/0692-statement-timeout]]"
  - "[[adr/0870-wasm-shared-array-buffer-cancel]]"
  - "[[adr/0111-engine-bounded-execution]]"
  - "[[adr/0028-user-visible-transactions]]"
---

# a connection hands out a cancel handle that ends its running statement from another thread

## Context

The engine ends a running statement through the cooperative `CancelToken`
([ADR-0111](./0111-engine-bounded-execution.md)): the executor polls it per
entity and answers `Error::Cancelled`. Three things set it today: the
statement deadline ([ADR-0692](./0692-statement-timeout.md)), a network
surface's transport (Bolt `RESET`, an HTTP disconnect), and on wasm32 the
host's shared flag ([ADR-0870](./0870-wasm-shared-array-buffer-cancel.md)).

An embedded caller has none of these. `Connection::query_with_params_cancellable`
takes a token, but only Rust can pass one; the C ABI builds a fresh token
inside each statement call and never exposes it. The Go, Java, JavaScript,
Python, Swift and .NET clients wrap the C ABI only, so none of them can stop a
statement the user abandoned: .NET's `QueryAsync(CancellationToken)` is
honoured only until the statement starts, and a Go `context` has nothing to
reach. The statement timeout is the one bound they have, and it needs the
budget chosen in advance.

The obstacle is the connection handle. The C ABI keeps the `Connection`
behind a `Mutex` and a statement call holds the lock for its whole run, so a
`relate_conn_cancel(conn)` that locks the connection would block until the
statement it means to stop has finished.

## Decision

1. **A `CancelHandle` is a clonable, `Send + Sync` Rust type** obtained from
   `Connection::cancel_handle()`. It holds a shared slot, not the
   connection: the slot is an `Arc` the connection and every handle clone
   share. `CancelHandle::cancel()` never touches the connection or its lock.
2. **`cancel()` ends the statement running on that connection at its next
   poll**, with the ordinary `Error::Cancelled` (message `query cancelled`, the code
   the engine's error classification already gives it), distinct from a
   timeout. A statement arms the slot
   when it starts (the same once-per-statement arming the deadline and the
   wasm flag use, `arm_polled_sources`): it installs its fresh token into
   the slot, and clears it when the statement settles. `cancel()` cancels the
   token currently installed, if any.
3. **Between statements `cancel()` does nothing.** It is not sticky and not
   queued: a cancel that arrives with no statement running is dropped, so a
   late cancel can never abort the next statement the caller starts. A caller
   that must be sure the cancel landed checks the statement's own result;
   a statement that finished first answers its own result, never an error.
4. **The slot is the lock-free path.** The slot is a mutex-guarded
   `Option<CancelToken>` held only for the install, clear and the
   cancel's clone-out, never across statement work, so it never contends with
   the connection's `Mutex<Connection>`. The C ABI stores the handle outside
   that mutex (a field of `relate_connection` next to its `poisoned` flag), so
   a cancel call from another thread reads the slot without locking the
   connection. A statement that has not yet reached its first poll still
   observes a cancel installed before it.
5. **A cancelled statement inside an open transaction is a statement
   failure; the transaction survives.** The explicit transaction already
   restores its scratch to the statement's mark when a statement fails
   ([ADR-0028](./0028-user-visible-transactions.md)), and a timed-out
   statement ends the same way ([ADR-0692](./0692-statement-timeout.md)): the
   cancelled statement's writes are undone, writes of earlier statements stay,
   and the caller may continue, commit or roll back. A cancel arriving during
   a commit's deferred re-check ends the commit with nothing durable decided
   and the transaction usable again (the existing `commit_cancellable`
   contract). A `CALL { … } IN TRANSACTIONS` statement keeps ADR-0692's rule:
   the in-flight batch rolls back, committed batches stay, and no
   `ON ERROR` mode absorbs the cancel.
6. **C ABI (additive).** `relate_conn_cancel_handle(conn, &out, &err)` returns a
   `relate_cancel_handle`; `relate_cancel_handle_cancel(handle)` requests
   the cancel and returns `void`; `relate_cancel_handle_free(handle)` releases
   it. A handle keeps the slot alive after the connection is closed, and
   cancelling it then is a no-op, so a canceller thread never races the
   connection's lifetime. `relate_cancel_handle_cancel` is safe from any
   thread and takes no connection lock.
   The error result and its code are the existing cancellation answer, never a
   failed call.
7. **Relation to ADR-0870.** The wasm shared-array-buffer flag stays as it is: a
   single-threaded host has no second thread to call `cancel()`, so it needs
   a flag the engine reads. Native has threads, so it takes a handle the
   engine does not poll as a foreign flag. Both feed the one `CancelToken`
   through `arm_polled_sources`, so a cancellation from either is the same
   `Error::Cancelled`, and a later ADR can unify the two behind one
   host-facing name without changing either contract. Nothing about the wasm
   build changes here.
8. **Clients come second and wrap the C ABI only.** Each client exposes the
   handle in its own idiom: .NET and Go bind a `CancellationToken` and a
   `context.Context` to it so a running statement stops; Python, Java,
   JavaScript and Swift get an explicit `cancel()` on the connection that
   is safe to call from another thread. They land after the ABI, in their own
   PR, per the C-ABI-first rule.

## Consequences

- An embedded host can stop a runaway or abandoned statement without a
  budget chosen in advance and without closing the connection.
- Native `Connection` gains one `Arc` slot and one lock taken once per
  statement start and settle; the per-row poll is unchanged, because the
  token the executor polls is the same token it polls today.
- The C ABI grows three symbols; the header, the byte-equal Go vendored
  header, the .NET header-coverage test and the C spec and example move
  with it.
- A cancel races the statement it targets by design: the caller learns the
  outcome from the statement's result, not from `cancel()`.

## Alternatives considered

- **Lock the connection in `relate_conn_cancel`.** Blocks behind the very
  statement it should stop.
- **A sticky cancel flag the next statement clears.** A late cancel then
  silently aborts the wrong statement, the failure Bolt's `RESET` ordering
  rules exist to prevent.
- **Per-statement handles returned from each call.** The statement call
  blocks until it settles, so the caller has no point at which to receive
  the handle; a connection-scoped handle needs no such point.
- **Reuse ADR-0870's flag on native.** It would make a foreign memory
  location the engine polls on every platform, for a capability a native
  thread can express with an owned handle.

## Later references

Decision 5 said a statement cancelled inside an open explicit transaction
fails only that statement and the transaction survives, "the same as a
timed-out statement". The engine's behaviour, which the implementation, its
tests and `docs/api` state, is that a cancelled statement ends with the
cancellation error and, like a timed-out one
([ADR-0692](./0692-statement-timeout.md)), fails the explicit transaction:
the next statement answers that a rollback is required, and the caller rolls
back. A statement in a `CALL { … } IN TRANSACTIONS` write batch is restored
to its mark and the batch stays, as decision 5 already said. This matches
Neo4j. No behaviour changed; the decision's sentence about the transaction
surviving is superseded by this note, and the rest of the decision stands.
