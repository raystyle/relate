---
type: adr
area: engine
claim: c8b1fe05589a9176669b65b62e756b63d88361fa
date: 2026-12-10
deciders: Relate maintainers
name: 0870-wasm-shared-array-buffer-cancel
status: accepted
tags:
  - wasm
  - cancellation
title: cancelling a running statement from outside the worker through a SharedArrayBuffer flag
REFERENCES:
  - "[[adr/0815-wasm-polled-statement-deadline]]"
  - "[[adr/0111-engine-bounded-execution]]"
  - "[[adr/0692-statement-timeout]]"
---

# cancelling a running statement from outside the worker through a SharedArrayBuffer flag

## Context

[ADR-0815](./0815-wasm-polled-statement-deadline.md) gave the browser build
a clock-polled statement deadline. It ends a statement the host budgeted in
advance. It cannot end one the user decides to stop: the statement runs
synchronously inside the worker, so the worker's event loop is blocked and a
`postMessage("cancel")` is not delivered until the statement returns. The
only remaining stop is terminating the worker, which drops the in-memory
graph and fails every other statement in flight. The wasm spec says so:
"Cancellation from outside the thread (a shared-memory flag) is not part of
this surface yet" (`docs/api/wasm/spec.md`, the statement-deadline section).

The only memory two threads share without a message is a
`SharedArrayBuffer`. Browsers construct one only on a cross-origin-isolated
page (`Cross-Origin-Opener-Policy: same-origin` and
`Cross-Origin-Embedder-Policy: require-corp`); Node, Deno and Bun construct
one without conditions.

## Decision

1. **The host supplies a flag.** `RelateDb` gains `setCancelSignal(signal)`;
   `signal` is an `Int32Array` over a `SharedArrayBuffer` and element `0` is
   the flag. `null` or `undefined` clears it. The flag is a separate
   JS-owned buffer, not the module's linear memory: the build stays
   single-threaded, with no atomics target feature. A value that is not an
   `Int32Array` over a `SharedArrayBuffer` is refused with a typed argument
   error, never silently accepted.
2. **The signal is per connection.** It is stored on the `Connection`
   beside `statement_timeout` and handed to the statement's `CancelToken`
   when the statement starts; a worker that holds two `RelateDb` handles
   cancels each independently. A connection reset (`install_handles`) carries
   the signal across exactly as it carries the timeout.
3. **The token reads it directly, on wasm32 only.** `CancelToken::check`
   does `Atomics.load` on the registered view through `js_sys` under
   `cfg(target_arch = "wasm32")`; `relate-core` already links `js-sys` there
   through `web-time`, so no new dependency enters. The field makes the token
   `!Send` on wasm32, which is correct for a single-threaded target; native
   keeps its `Send + Sync` token for the timer thread.
4. **Its own stride.** The signal read is strided on a counter of its own,
   incremented on every poll while a signal is registered, so it works with
   no statement timeout set (ADR-0815's clock stride only runs when a
   deadline is set). Every 256th poll reads the flag; a non-zero value
   cancels the token.
5. **Level-triggered; the engine only reads.** The engine never writes the
   flag. The host sets it to stop a statement and clears it
   (`Atomics.store(flag, 0, 0)`) once `execute` has settled. Any non-zero
   value cancels. A request set while no statement runs ends the next
   statement, which the host avoids by clearing; the spec states this. A
   request that arrives after the statement's final poll is not honored,
   because nothing could honor it.
6. **The cause is the first one.** An external cancel records the cancel
   cause once; a deadline that fires while the statement unwinds does not
   overwrite it. A statement cancelled from outside with a timeout armed
   returns `query cancelled`, not `query timed out`. The wasm wire error is
   message-only, so the distinction is that text, as for native.
7. **Usable from a worker.** `RelateDb.open` runs in a worker, so the page
   creates the `SharedArrayBuffer`, posts it to the worker (shared by
   structured clone), and the worker calls `setCancelSignal`. A page-thread
   `:memory:` handle cannot be cancelled from the same page: nothing can run
   while it executes.
8. **Isolation is the host's requirement.** `setCancelSignal` is optional.
   Without a `SharedArrayBuffer` the host has no cancel from outside, and
   `setStatementTimeout` remains the stop that needs no isolation.
9. **Limit.** The stop is cooperative: it lands at the next strided poll,
   and a statement that never polls is not ended; a shape that polls too
   rarely gets a poll at that site.

## Alternatives rejected

- **Terminate the worker.** Works today; loses the graph and every other
  in-flight statement.
- **`postMessage` to the worker.** Not delivered while the statement blocks
  the worker's event loop.
- **Engine consumes the request (`compareExchange`).** Makes the engine
  write another thread's memory from the poll, leaves any value but the
  expected one set, and races with the host's next request. Reading only is
  the fewest failure modes.
- **Engine clears the flag at statement start.** Silently drops a request
  that raced ahead of the call.
- **A host-registered `fn() -> bool` in `relate-core`.** A bare function
  cannot capture a per-handle view, and the dependency it avoids is already
  there.
- **Wasm threads with shared linear memory.** Needs an atomics build of the
  engine and its dependencies, a nightly rebuild of std, a size cost on a
  bundle ADR-0100 already budgets tightly, and the same isolation
  requirement.
- **Yielding to the event loop (Asyncify or a resumable executor).** Slows
  every statement and changes the execution model for one rare control.

## Consequences

- A console can stop a running statement without losing the graph, on an
  isolated page or any server-side runtime.
- Replaces the closing sentence of the wasm spec's statement-deadline
  section with the signal's contract, and settles the first bullet of
  ADR-0815's "Not decided here".
- A JS call every 256 polls while a signal is registered, and nothing while
  none is.
- Test: Node `worker_threads` (a worker runs a long statement, the main
  thread stores `1`, the statement returns `query cancelled`; with a timeout
  also armed the cause stays `cancelled`; after the host clears the flag the
  next statement succeeds; a reset keeps the signal). A browser run served
  with COOP and COEP is a later addition.

## Not decided here

- A per-call signal on `execute`, and an index other than `0`.
- An `AbortSignal` bridge; a host can wrap one with `Atomics.store`.
