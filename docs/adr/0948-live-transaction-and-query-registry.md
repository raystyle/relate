---
type: adr
area: engine
claim: 57685bd1927e2793acbc64fc699cc7fab9126973
date: 2026-12-19
deciders: Relate maintainers
name: 0948-live-transaction-and-query-registry
status: accepted
tags:
  - transactions
  - cypher
  - observability
  - cancellation
title: Store-wide live transaction and query registry for SHOW TRANSACTIONS and TERMINATE TRANSACTIONS
REFERENCES:
  - "[[adr/0028-user-visible-transactions]]"
  - "[[adr/0116-fixed-namespaces-community-edition-semantics]]"
  - "[[adr/0309-bolt-summary-metadata-neo4j-4-4]]"
  - "[[adr/0590-administration-command-composition-boundary]]"
  - "[[adr/0906-connection-cancel-handle]]"
---

# ADR-0948: Store-wide live transaction and query registry for SHOW TRANSACTIONS and TERMINATE TRANSACTIONS

## Context

`SHOW TRANSACTION[S]` and `TERMINATE TRANSACTION[S]` are already parsed,
validated against the canonical 40-column table (`relate-front/src/show_columns.rs`),
and routed through the catalog executor (`relate-executor/src/exec/catalog_show/transactions.rs`).
Until now, both commands were stubs:

- `SHOW TRANSACTIONS` returned a single hardcoded self-row (`neo4j-transaction-1`)
  and never observed other connections' open explicit transactions or concurrent
  statements.
- Thirty-one of the forty `YIELD *` columns — including `startTime`,
  `elapsedTime`, `currentQueryId`, `currentQueryStartTime`,
  `currentQueryElapsedTime`, `currentQueryProgress`, and live `metaData` — were
  always `Null` or empty.
- `TERMINATE TRANSACTIONS` unconditionally reported `"Transaction not found."`
  and never cancelled a running statement or open transaction.

In Neo4j 5.x and Cypher 25 there is no separate `SHOW QUERIES` command; active
queries are surfaced as columns of `SHOW TRANSACTIONS` and stopped via
`TERMINATE TRANSACTIONS`.

## Decision

1. **Store-wide live registry on `Shared`.** `Database` owns a lock-protected
   `LiveTransactionRegistry` (implementing `relate_engine_api::TransactionRegistry`)
   keyed by canonical transaction id `<database>-transaction-<id>`, where `<id>`
   is minted monotonically from `Shared::next_txn_id`.
2. **RAII lifecycle registration for explicit and autocommit transactions.**
   - Opening an explicit transaction (`Connection::begin`) registers an entry
     whose lifetime matches `OpenTxn`: it remains visible while idle between
     statements (`currentQuery*` and `parameters` are `Null`, `status` is
     `"Running"` or `"Terminated"`) and unregisters on commit, rollback, or
     connection drop.
   - Executing a statement registers an active query slot on the enclosing
     explicit transaction — or, for autocommit statements, registers a
     statement-scoped transaction entry — via an RAII guard that unregisters on
     completion or unwind.
   - `tx.setMetaData` updates are visible live through the transaction's shared
     `TxMetadata` handle.
3. **Truthful runtime columns (no fabricated metrics).**
   - Default bare `SHOW TRANSACTIONS` keeps the 7-column header
     (`transactionId`, `currentQuery`, `database`, `username`, `status`,
     `connectionId`, `clientAddress`).
   - `YIELD *` keeps the 40-column alphabetical header.
   - Real engine state populates: `transactionId`, `database`, `username`,
     `connectionId` (`""` for embedded connections), `clientAddress` (`Null`
     for embedded), `protocol` (`"embedded"`), `startTime` (`ZONED DATETIME`
     UTC), `elapsedTime` (`DURATION`), `status` (`"Running"` / `"Terminated"`),
     `statusDetails`, `metaData`, `currentQueryId` (`query-<id>`),
     `currentQuery`, `currentQueryStartTime`, `currentQueryElapsedTime`,
     `currentQueryStatus` (`"running"`), `parameters`, and
     `currentQueryProgress`.
   - `currentQueryProgress` is a 11-key `MAP` matching Cypher 25 (`fileLinesRead`,
     `labelsAdded`, `labelsRemoved`, `nodesCreated`, `nodesDeleted`,
     `propertiesSet`, `relationshipsCreated`, `relationshipsDeleted`,
     `transactionsCommitted`, `transactionsRolledBack`, `transactionsStarted`)
     backed by lock-free `AtomicU64` counters updated live by `WriteScratch`,
     `LOAD CSV`, and `CALL { ... } IN TRANSACTIONS`.
   - Columns without Relate engine state (lock counts, JVM heap/page-cache
     counters, planner/runtime strings, etc.) remain typed `Null`.
4. **Live `TERMINATE TRANSACTIONS`.**
   - Canonicalizes each requested id (lowercasing the `<database>` prefix before
     `-transaction-`) and looks it up in the registry.
   - When found, marks the entry `Terminated`, cancels its active `CancelToken`
     (and marks an explicit transaction terminated so any subsequent statement or
     commit fails with `QueryCancelled`), and emits
     `(transactionId, username, "Transaction terminated.")`.
   - When absent or `Null`, emits `(transactionId, Null, "Transaction not found.")`.
   - Terminating the calling transaction marks it terminated while allowing the
     `TERMINATE TRANSACTIONS` statement itself to return its result row.

## Consequences

- `SHOW TRANSACTIONS` and `TERMINATE TRANSACTIONS` work across concurrent
  connections in embedded and served deployments, exposing live queries,
  timings, metadata, and real-time mutation/progress counters.
- Statements with no `SHOW TRANSACTIONS` overhead pay only two brief mutex
  updates (entry/exit) for autocommit registration, and `WriteScratch`
  counter increments are relaxed atomic adds.
- Existing tests that asserted `elapsedTime IS NULL` or `"Transaction not found."`
  for live ids are updated to assert the live contract; `SHOW TRANSACTIONS`
  and `TERMINATE TRANSACTIONS` require a live `TransactionRegistry` on the
  execution context (returning an internal error if absent).
- Trust boundary: Relate follows Community Edition semantics (single-principal
  embedded handles and single shared bearer token on network surfaces, with no
  multi-user RBAC), so every authorized client of a store can observe and
  terminate active transactions on that store, matching Neo4j Community Edition.
