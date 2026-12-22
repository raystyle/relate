---
type: adr
area: surface
claim: e2a4d6a7f0cea5f29cd681a804a4a6c594daf051
date: 2026-12-03
deciders: Relate maintainers
name: 0775-wasm-explicit-transactions
status: accepted
tags:
  - transactions
  - wasm
title: The wasm surface exposes the connection's explicit transactions
REFERENCES:
  - "[[adr/0028-user-visible-transactions]]"
  - "[[adr/0084-reinstate-wasm-distribution]]"
  - "[[adr/0145-wasm-opfs-vfs]]"
  - "[[adr/0278-npm-distribution]]"
  - "[[adr/0310-bolt-bookmarks]]"
  - "[[adr/0502-typed-c-abi-v2]]"
---

# 0775. The wasm surface exposes the connection's explicit transactions

## Context

[ADR-0028](./0028-user-visible-transactions.md) made the connection's
explicit transaction — `begin`, statements on one pinned snapshot and one
private overlay, `commit` as one WAL record, `rollback` discarding it —
part of the engine API, and enumerated where surfaces expose it: Rust
`Connection`, the C ABI, Bolt, the CLI meta-commands, the language
clients wrapping the C ABI (§7). That enumeration predates the reinstated
wasm surface ([ADR-0084](./0084-reinstate-wasm-distribution.md),
[ADR-0145](./0145-wasm-opfs-vfs.md)): the npm package
([ADR-0278](./0278-npm-distribution.md)) exports `execute`, `classify`,
`executeScript`, `reset` — every statement auto-commits.

A page therefore cannot group statements. The what-if shape — set a
value, read the result, put it back — needs a second compensating write;
if the tab closes between the two writes, or the undo write fails, the
in-memory graph keeps the first write. `BEGIN` / `COMMIT` / `ROLLBACK`
as Cypher are parse errors ([ADR-0028](./0028-user-visible-transactions.md) §8, deliberate), so the page
has no spelling for a transaction at all.

## Decision

`RelateDb` gains three methods, pass-throughs to the handle's one
`Connection` — [ADR-0028](./0028-user-visible-transactions.md) §7's trio, the same shape the C ABI and the
Python connection expose:

- `begin(): void` — start the explicit transaction. Nested `begin`
  throws (`already in a transaction`).
- `commit(): string | undefined` — durably commit and return the
  transaction's bookmark, the `relate:<n>` commit-sequence form
  ([ADR-0502](./0502-typed-c-abi-v2.md) §7, [ADR-0310](./0310-bolt-bookmarks.md)); `undefined`
  when the transaction committed nothing — no bookmark is fabricated for
  a commit that crossed no WAL boundary. `commit` without `begin`
  throws (`no transaction`).
- `rollback(): void` — discard the transaction's writes. `rollback`
  without `begin` throws (`no transaction`).

Every `execute` / `executeScript` statement between `begin` and the end
runs inside the transaction on the handle's one connection: reads see
the pinned snapshot plus the transaction's own writes, per-statement
stats are unchanged, and nothing is durable until `commit`. Engine
refusals cross as JS `Error`s carrying the engine's authored text
(`transaction failed; rollback required` after a failed statement, the
write-write conflict at commit, the read-only refusal on a read-only
handle). `reset()` drops the connection, and connection drop is the
implicit rollback ([ADR-0028](./0028-user-visible-transactions.md) §5): the discarded transaction is
never checkpointed.

`BEGIN` / `COMMIT` / `ROLLBACK` stay out of the parser
([ADR-0028](./0028-user-visible-transactions.md) §8): the methods are the surface, as on every other
binding.

## Alternatives considered

- **A script-level atomic option** —
  `executeScript(script, params, { atomic: true, rollback: true })`:
  one transaction around the script, rolled back at the end. A smaller
  surface, and it covers the set-read-undo case, but it hides the
  transaction — no read between the writes, no bookmark, no caller say
  in commit versus rollback — and no other surface carries a
  script-level atomic mode. It would be a one-surface dialect of
  [ADR-0028](./0028-user-visible-transactions.md)'s connection-scoped model. Rejected; the methods keep
  the cross-surface shape.
- **`inTransaction()` as a fourth method** — a read predicate, not
  lifecycle. The C ABI's trio has none, and the ask is the trio.
  Rejected here; if one surface gains such a predicate, they all do
  (the result-metadata parity rule).
- **An `autocommit` property like Python's** — Python's toggling
  connection is its DB-API shape; JS has no such convention, and
  explicit `begin` reads better there. Rejected.
- **Cypher `BEGIN` / `COMMIT` / `ROLLBACK` statements** — rejected in
  [ADR-0028](./0028-user-visible-transactions.md) §8: not in the pinned TCK, and it would invent
  dialect. Unchanged.

## Consequences

- The generated `relate.d.ts` gains the three methods; the npm
  package's public API grows (spec, example, and the CLI skill's
  client-wasm reference ride the same change).
- The handle's one connection carries ADR-0028's
  one-transaction-per-connection limit: a second `begin` before the end
  throws, and `execute` inside the transaction is that transaction's
  statement, never an auto-commit one.
- A long-lived transaction in a page pins its snapshot and overlay
  until it ends — the same memory shape as every surface — and the
  browser build has no timer thread, so nothing reaps it for the page.
- An OPFS handle's `commit` is the Full-durability WAL commit
  ([ADR-0145](./0145-wasm-opfs-vfs.md)).
