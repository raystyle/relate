---
type: adr
area: engine
claim: 261e330072419ad72d0b4b58f30cce0340092056
name: 0937-query-type-dead-writes-and-load-csv-reads
status: accepted
tags:
  - planner
  - query-type
  - result-metadata
title: queryType reports a write on a provably empty stream and a LOAD CSV as reads
REFERENCES:
  - "[[adr/0116-fixed-namespaces-community-edition-semantics]]"
  - "[[adr/0162-query-type-on-result-and-bolt]]"
  - "[[adr/0332-query-type-w-rw-by-returned-columns]]"
  - "[[adr/0402-zero-effect-write-notes]]"
  - "[[adr/0742-bolt-read-access-mode]]"
  - "[[adr/0820-call-subquery-classified-by-body]]"
---

# ADR-0937: queryType reports a write on a provably empty stream and a LOAD CSV as reads

## Context

The access fold behind `queryType` counts every `CREATE` / `SET` / `REMOVE` /
`DELETE` and every `LOAD CSV` as a write ([ADR-0332](./0332-query-type-w-rw-by-returned-columns.md),
[ADR-0402](./0402-zero-effect-write-notes.md)). Two statement families therefore
report a type Neo4j does not:

- `MATCH (n) WHERE false CREATE (:Zed)` reports `w`. Neo4j plans no write
  operator for a write whose input row stream is statically empty and reports
  `r`. The same holds for `1 = 2`, `NOT true`, `false AND x`, `FILTER false`
  and `WITH n WHERE false`.
- `LOAD CSV FROM '…' AS row RETURN row` reports `rw`, and `… FINISH` reports
  `w`. A `LOAD CSV` reads a file; Neo4j reports `r`.

Clients that decide from the type (a managed read, an agent guard) refuse or
mis-route statements that write nothing. Read-only enforcement never used the
fold: it keys on the executor's write-attempt fact ([ADR-0742](./0742-bolt-read-access-mode.md)),
and the namespace write gate ([ADR-0116](./0116-fixed-namespaces-community-edition-semantics.md))
shares the fold but must stay conservative.

## Decision

1. **`LOAD CSV` is a read in the `queryType` projection.** A write clause that
   follows it (`LOAD CSV … CREATE`) is still the write, so `w` / `rw` stay for
   those statements.
2. **A data write on a provably empty row stream contributes no write.**
   The stream is provably empty after a non-optional `MATCH`, a pass-through
   `WITH` (bare variables or `*`, no `DISTINCT`, grouping, `ORDER BY`, `SKIP`,
   `LIMIT`) or `FILTER`, or a `CALL … YIELD … WHERE`, whose predicate folds to
   the constant `false`. The fold knows literals, the plan cache's placeholders
   for them, `NOT`, `AND`, `OR`, `XOR`, integer `+ - *`, unary signs and
   comparisons of numbers. `null`, `x OR false`, a caller's parameter, and any
   runtime-dependent value are not constant `false`.
3. **The empty run ends where rows can come from nowhere:** `UNWIND`, `CALL`,
   `CALL { … }`, `LOAD CSV`, a projecting `WITH`, `MERGE`, `FOREACH`, a `WITH`
   after an `OPTIONAL MATCH`, and a `MATCH` or `WITH` after a dead write. This
   mirrors Neo4j's planner; every shape not listed keeps its write class.
   `MERGE`, `FOREACH`, `CALL { … } IN TRANSACTIONS` and writes-flagged
   procedures are never dead.
4. **Only `queryType` changes.** The fold takes a projection parameter; the
   namespace gate and the write route keep the conservative projection, so a
   dead write is still gated and routed as a write. Read-only access mode still
   refuses the statement: it keys on the write attempt, not the type.
5. **One function, all surfaces.** `query_type` stays the single classifier
   behind `--classify`, `QueryResult`, Bolt, HTTP, FFI, Python and MCP.

## Alternatives considered

- **Apply the rules to the namespace gate too.** Rejected: the gate protects
  `system` and read-only namespaces; a statement that merely looks dead must
  not slip past it on a folding bug.
- **Fold constants in the planner and drop the dead write from the plan.**
  Rejected: changes execution, plans and counters for a metadata fix.
- **Classify any `LIMIT 0` / `UNWIND []` / `null` predicate as dead.** Rejected:
  Neo4j keeps these `w`; matching it is the goal.

## Consequences

- Statements in the two families report `r`; the controls (`WITH n LIMIT 0
  CREATE`, `UNWIND [] AS i CREATE`, `MERGE` after a false filter, plain
  `CREATE`) stay `w`.
- The read gates do not widen. `QueryResult::is_write_routed()` exposes the
  conservative write-route classification (every write clause, dead writes and
  `LOAD CSV` included), mirrored across every surface that exposes `queryType`
  (C ABI `relate_result_is_write_routed`, Python `write_routed`, WASM/JS/Swift
  `writeRouted`, Go/C# `WriteRouted`, Java `isWriteRouted()`). MCP read tools,
  HTTP READ transactions, Swift read transactions, `relate-eggs` (`.graph`,
  `.explain-art`) and ontology read-tool linting refuse or flag anything
  write-routed, and the server/eggs read gates run armed `AccessMode::Read`, so
  neither a `LOAD CSV` nor a dead write slips past them on the strength of
  `queryType` alone.
- Pinned by planner unit tests, facade tests (`Connection::classify`, normal
  and READ-mode execution of a dead write, ontology tool linting), eggs tests,
  client surface tests and the CLI `--classify` docs.
