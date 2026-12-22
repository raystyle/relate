---
type: adr
area: engine
claim: ec1035dccc4d15371345d14415dd0d0d5953fcc1
date: 2026-12-08
deciders: Relate maintainers
name: 0815-wasm-polled-statement-deadline
status: accepted
tags:
  - wasm
  - timeout
  - cancellation
title: a clock-polled statement deadline for the browser build
REFERENCES:
  - "[[adr/0111-engine-bounded-execution]]"
  - "[[adr/0692-statement-timeout]]"
---

# a clock-polled statement deadline for the browser build

## Context

[ADR-0692](./0692-statement-timeout.md) put one statement deadline on every
surface that has a thread: a shared timer thread cancels the statement's
`CancelToken`. wasm32 has no threads, so `deadline::arm` arms nothing there
and the package exposes no timeout. A host that must end a long statement
terminates its worker, which drops an in-memory graph and fails every other
statement in flight.

The executor already polls the token through one canonical read
(`CancelToken::check`, [ADR-0111](./0111-engine-bounded-execution.md)). The
poll runs at every site that can do slow work, so a statement that is
running is also reading the token. Nothing needs to *push* the cancellation
if the poll can *pull* it from a clock.

## Decision

1. **The token carries an optional polled deadline.** `CancelToken` holds
   one monotonic deadline (nanoseconds from a process epoch, `0` = none) in
   the shared state, so every clone sees it. `CancelToken::check` reads the
   clock only when a deadline is set, and then only on every 256th poll, so
   an un-bounded statement pays one relaxed atomic load and a bounded one
   amortises the clock read. At or past the deadline the check cancels the
   token with the timeout cause (`cancel_timed_out`), so the existing
   rewrite to `Error::TimedOut { limit_ms, requested }` applies unchanged.
2. **wasm32 `deadline::arm` sets the polled deadline** instead of arming
   nothing; its guard clears the deadline on drop. Native keeps the timer
   thread: it still ends a statement that is blocked and not polling, which
   a polled deadline cannot. The clock is `web-time` (already a workspace
   dependency; `performance.now()` on wasm32).
3. **The package takes the option per statement.** `RelateDb.execute`,
   `executeScript` and `classify` stay as they are; `RelateDb` gains
   `setStatementTimeout(ms)` (`0` or `undefined` clears it), the same
   spelling the other JavaScript surfaces use, backed by
   `Connection::set_statement_timeout`. A per-call `options.timeout_ms`
   argument is deferred: it would change three signatures for the same
   effect, and a console sets the budget once.
4. **The error is the existing one.** A timed-out statement returns the
   `TimedOut` envelope with the ADR-0692 code; the database stays usable and
   an open explicit transaction fails as it does after any cancellation.
5. **Limit of the mechanism.** The deadline is cooperative. It ends a
   statement at its next poll, not mid-instruction, and cannot end a
   statement that never polls. Where a statement shape does not poll often
   enough, the fix is a poll at that site, not a different mechanism.

## Consequences

- A host reports Stop as a statement error, not a worker restart.
- Amends the "no timeout on wasm32" line of ADR-0692 §2 and the wasm spec's
  "No statement timeout" section, which become a deadline section.
- A polled clock read is a JS call on wasm32; the 256-poll stride bounds it.
- Resolution is the poll interval, not the timer's: a statement overruns by
  at most the time between polls.

## Not decided here

- Cancellation from outside the thread (a `SharedArrayBuffer` flag the
  page sets and the executor polls). It needs a cross-origin-isolated page
  and a second polled source; it reuses this ADR's poll and gets its own
  ADR.
- A per-call `options.timeout_ms` on `execute`.

## Later references

[ADR-0870](./0870-wasm-shared-array-buffer-cancel.md) settles the first "Not decided here" item: cancellation from outside the thread through a `SharedArrayBuffer` flag the executor polls.
