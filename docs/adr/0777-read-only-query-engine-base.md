---
type: adr
area: engine
claim: 7b94bf0b5ff5dfb904dd0d96813bee70a9664a6b
date: 2026-12-04
deciders: Relate maintainers
name: 0777-read-only-query-engine-base
status: accepted
tags:
  - executor
  - planner
title: Split the query engine seam into a read-only base and a writable extension
REFERENCES:
  - "[[adr/0527-write-engine-seam]]"
  - "[[adr/0548-query-engine-seam]]"
---

# 0777: Split the query engine seam into a read-only base and a writable extension

## Context

[ADR-0548](./0548-query-engine-seam.md) made the query engine a
replaceable half of Relate, behind one trait. That trait bundles two
contracts. One is reading: costing a plan and executing it against a
snapshot. The other is being written through Relate: transaction
scratch, write execution, redo replay, version coordination, and the
graph export and import a write engine checkpoints and recovers through
([ADR-0527](./0527-write-engine-seam.md)).

Some engines will never be written through Relate. Their data is built
outside it, in memory by a host or on storage another process owns, and
Relate only plans and runs queries over it. Such an engine has no redo
to apply, no scratch to hold, and no checkpoint to export. Under the
single trait it must still supply every one of those members.

## Decision

The query engine seam is two traits.

- **The read-only base** is what any query engine supplies: the result
  type, the planner's cost input for one statement, and read execution
  over a snapshot. It requires nothing of the graph's export or import.
- **The writable extension** builds on the base. It adds transaction
  scratch, write execution, redo drain and replay, snapshot-pin and
  version coordination, and requires the graph export and import.

The in-memory engine implements both and behaves as before. The traits
stay coarse, one call per statement or per commit, as
[ADR-0548](./0548-query-engine-seam.md) decided. The planner, the front
end, and the language stay shared.

This decision changes the contract only. The facade still reaches the
in-memory engine as it did, and no public open option, store format, or
`relate::Database` behavior changes. Routing the facade through the
traits, selecting an engine other than the in-memory one, a planner
capability model, and shared expression evaluation each need their own
decision. The base makes no compatibility promise to engines outside
this workspace.

## Alternatives considered

- **Keep one trait and let a read-only engine refuse the write
  members** — rejected: it fabricates failure paths for calls the type
  system can rule out, and forces an export a read-only engine cannot
  honestly provide.
- **A separate read-only trait unrelated to the query engine** —
  rejected: two read contracts would have to stay aligned, and the
  facade would need two read paths.
- **A capability flag on the single trait** — rejected: it moves a
  distinction the type system can express to a runtime check at every
  call site.

## Consequences

- An engine can be built against the read surface alone. A stub that
  implements only the base proves this in the contract crate's tests.
- The in-memory engine's execution is untouched, so the existing latency
  and memory gates remain the check that the split cost it nothing.
- Facade code paths that call the in-memory engine directly are
  unchanged and remain the next step toward selecting another engine.
- A read-only engine still needs the shared evaluation and the planner's
  view of what it can run before it can pass the language suites; those
  are follow-up decisions.
