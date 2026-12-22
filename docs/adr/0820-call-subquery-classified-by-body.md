---
type: adr
area: engine
claim: e54279eeee034ede507f157802e20f28b6743818
name: 0820-call-subquery-classified-by-body
status: accepted
tags:
  - query-type
  - planner
title: A CALL subquery is classified by its body, not outright as a write
REFERENCES:
  - "[[adr/0116-fixed-namespaces-community-edition-semantics]]"
  - "[[adr/0162-query-type-on-result-and-bolt]]"
  - "[[adr/0332-query-type-w-rw-by-returned-columns]]"
  - "[[adr/0402-zero-effect-write-notes]]"
  - "[[adr/0503-template-keyed-plan-cache]]"
  - "[[adr/0742-bolt-read-access-mode]]"
---

# ADR-0820: A CALL subquery is classified by its body, not outright as a write

## Context

The access fold behind `queryType` and the namespace write gate counted every
top-level `CALL { … }` as a write without looking at the body. A statement
that only reads through a subquery therefore reported `rw`: `EXPLAIN CALL ()
{ MATCH (n) RETURN n } RETURN n` said `rw` on a read-only connection, and
clients that decide from the query type (a managed read, an agent's guard)
refused statements that write nothing. ADR-0402 recorded the outright rule as
deliberate and conservative; ADR-0503 and ADR-0742 lean on it. Read-only
enforcement itself never used the fold — it keys on the executor's mutation
fact (ADR-0742) — so the over-classification only misreported and
over-restricted.

## Decision

1. **A `CALL { … }` is classified by its body.** The fold descends into the
   body with the same helper the `WHEN`/`ELSE` arm uses. A write in any
   branch (a `UNION` arm, a `NEXT` stage, a nested `CALL { … }`, a
   writes-flagged procedure) makes the statement a write; a body that only
   reads leaves it a read. `OPTIONAL CALL` and parameterized scopes follow
   the same rule.
2. **`CALL { … } IN TRANSACTIONS` stays a write.** Its batches commit as they
   run, so it keeps the write classification whatever its body does, and
   with it the write route and the plan-cache exclusion.
3. **One fold, one answer for every projection.** The namespace write gate
   shares the fold, so a read-only `CALL { … }` no longer counts as a write
   there either. The Neo4j CE probe behind the old rule (a read-only
   statement that *concludes* with `CALL { … }` is rejected, 42N71) is not
   reproduced: Relate is lenient where CE refuses at semantic-check time and
   admits the statement.
4. **Plan cache.** Read-only `CALL { … }` statements classify `r` and become
   cache-eligible; writing and `IN TRANSACTIONS` forms stay excluded.

## Consequences

- `queryType` is `r` for a read-only subquery statement on every surface.
- The MCP read tool and HTTP/Bolt READ routing admit read-only `CALL { … }`
  statements; read-only enforcement is unchanged.
- ADR-0402's rejection of a precise query type for `CALL { … }` no longer
  holds; its effect fact (the applied-change criterion) is unaffected.

## Alternatives considered

- **A separate "may write" fact for `queryType`, fold kept conservative.**
  Rejected: a second classifier beside the fold, and the namespace gate and
  cache would keep the over-classification.
