---
type: adr
area: engine
claim: 7ff050234b74cf34f2b77998b154c5c4dbb97713
date: 2026-12-21
deciders: Relate maintainers
name: 0994-snapshot-isolation-is-the-isolation-level
status: proposed
tags:
  - semantics
  - transactions
title: Snapshot isolation is Relate's isolation level
REFERENCES:
  - "[[adr/0015-optimistic-wal-commits]]"
  - "[[adr/0017-client-conflict]]"
  - "[[adr/0028-user-visible-transactions]]"
  - "[[adr/0038-lock-free-snapshot-pins]]"
  - "[[adr/0077-embedded-durability-boundary]]"
  - "[[adr/0439-commit-time-uniqueness]]"
  - "[[adr/0793-eager-clause-boundary]]"
  - "[[adr/0859-eager-boundary-named-footprint-conflicts]]"
---

# 0994: Snapshot isolation is Relate's isolation level

## Context

Relate's concurrency control was decided in pieces. [ADR-0015](./0015-optimistic-wal-commits.md) introduced optimistic commits with first-committer-wins on write sets and is superseded (its retry loop by [ADR-0017](./0017-client-conflict.md)); [ADR-0038](./0038-lock-free-snapshot-pins.md) fixed how snapshots are pinned; [ADR-0028](./0028-user-visible-transactions.md) stretched the protocol across statements and rejected write-skew detection by pointing back at ADR-0015. [ADR-0439](./0439-commit-time-uniqueness.md) added constraint admission at commit and says write skew is "unchanged". No accepted ADR names the resulting isolation level, so users and verification work have had to reconstruct it from four records.

## Decision

**Relate provides snapshot isolation, with each connection also seeing its own earlier commits (strong-session snapshot isolation). It is a documented relaxation of serializability.** Stated as the behaviour that exists today:

1. **Snapshot reads.** A transaction, or an auto-commit statement, reads the last committed state at its snapshot plus its own writes; the snapshot is pinned at `begin` (or statement start) without a database-wide lock ([ADR-0038](./0038-lock-free-snapshot-pins.md), [ADR-0028](./0028-user-visible-transactions.md)). Other connections never see uncommitted writes. Within one statement, a clause observes the pending writes of earlier clauses ([ADR-0793](./0793-eager-clause-boundary.md), [ADR-0859](./0859-eager-boundary-named-footprint-conflicts.md)).
2. **First committer wins on write sets.** A transaction commits only if no transaction that committed after its snapshot wrote an entity it wrote (node or relationship mutations and deletes, a relationship whose endpoint was deleted since, an id already created, and index, constraint and catalog changes). Otherwise its commit fails with `Error::Conflict` (`write-write conflict`), nothing is appended, and the engine does not retry; the client retries, aborts or compensates ([ADR-0017](./0017-client-conflict.md)). Reads are not part of the write set.
3. **Commit-time uniqueness.** Constraint admission runs at commit against the committed state, so two concurrent transactions cannot both commit the same `unique` or `key` value; the loser gets the same `Error::Conflict` ([ADR-0439](./0439-commit-time-uniqueness.md)).
4. **Read your own commits, per connection.** A connection's auto-commit write is applied before its `query` returns, and the next statement or `begin` pins a snapshot at or after it, so a connection always sees its own earlier commits ([ADR-0028](./0028-user-visible-transactions.md) item 1). Across connections, a snapshot taken after another connection's commit returned includes it in the tests below, but this ADR does not claim a real-time ordering guarantee across connections.
5. **Write skew is allowed and not detected.** Two transactions that read overlapping data and write disjoint entities both commit, and the result may be one no serial order produces (an anti-dependency cycle, anomaly G2). There is no read-set validation and no serializable snapshot isolation.
6. **A failed statement fails the transaction.** A statement error in an explicit transaction leaves it open in a failed state: further statements and `commit` are refused with `transaction failed; rollback required`, and only `rollback` (or dropping the connection) ends it. No effect of a failed transaction can commit. See the open question below for what this means to clients.

### A documented relaxation of serializability

Applications that need serializable behaviour must make the conflict explicit by writing a common entity, such as a guard or version property that every transaction in the invariant increments. Two transactions that both write it have overlapping write sets, so one fails with a conflict.

Worked example, two accounts with the invariant `sum(balance) >= 0`. Each transaction checks the sum is at least 80, then withdraws 80 from a different account. Both ran on an in-memory database through two connections (`begin`, statements, `commit`):

```cypher
CREATE (:Account {id: 'checking', balance: 50}), (:Account {id: 'savings', balance: 50})
// A and B: MATCH (x:Account) RETURN sum(x.balance) AS total
// A: MATCH (x:Account {id: 'checking'}) SET x.balance = x.balance - 80
// B: MATCH (x:Account {id: 'savings'})  SET x.balance = x.balance - 80
```

Observed: both transactions read `total = 100`; A's commit succeeded; B's commit succeeded; final balances `checking = -30`, `savings = -30`, sum `-60`, so the invariant is broken. With the guard, each transaction first runs `MATCH (g:Guard {id: 'accounts'}) SET g.version = g.version + 1 WITH g MATCH (x:Account {id: ...}) SET x.balance = x.balance - 80`; observed: A's commit succeeded, B's commit returned `Error::Conflict`, final balances `checking = -30`, `savings = 50`. B retries on a fresh snapshot, reads the new sum and decides again.

### Independent of durability mode

Isolation does not depend on the durability mode (`full`, `everysecond`, `snapshot`, `memory`). The relaxed modes weaken what survives a crash, not what concurrent transactions see ([ADR-0077](./0077-embedded-durability-boundary.md): live reads observe applied commits immediately).

### Errors raised today

Classification is `relate_error::error_info`, the one table the surfaces consume; the values below were read from it, not from each surface's wire.

| Situation | Message | Neo4j code | GQLSTATUS | Retryable |
|---|---|---|---|---|
| `begin` while a transaction is active | `semantic error: already in a transaction` | `Neo.ClientError.Statement.SemanticError` | `42000` | no |
| `commit` / `rollback` without a transaction | `semantic error: no transaction` | `Neo.ClientError.Statement.SemanticError` | `42000` | no |
| Statement or `commit` after a failed statement | `semantic error: transaction failed; rollback required` | `Neo.ClientError.Statement.SemanticError` | `42000` | no |
| Write under read access mode, including inside a transaction | `semantic error: AccessMode: Writing in read access mode not allowed. Attempted write to neo4j` | `Neo.ClientError.Statement.AccessMode` | `42N02` | no |

A write inside a HTTP `READ` transaction is refused earlier, by classification, with a 400 `writing is not allowed in a READ transaction`, and the statement never reaches the engine.

## Open question: what happens to the transaction when a statement fails

For the owner to decide at acceptance. Today the transaction stays open in a failed state and only an explicit rollback ends it (item 6).

- **Bolt.** The failing message answers `FAILURE` and the session enters FAILED; every later `RUN`, `PULL`, `DISCARD`, `BEGIN`, `COMMIT` and `ROLLBACK` is answered `IGNORED` until the client sends `RESET`, which rolls the open transaction back. A failure of a deferred statement surfaces on the next `RUN` as `transaction failed; rollback required`. `ROLLBACK` itself is ignored while FAILED, so `RESET` is the way out.
- **HTTP transaction routes.** A failing statement returns its error envelope and the transaction stays registered, with its idle deadline refreshed ("the transaction survives for the client to close"); later statements run on the failed connection and are refused by the engine; `commit` is refused, and rollback (or idle expiry, which drops the connection and rolls back) closes it.
- **C ABI and Rust.** `Connection::query` returns `Err` while `in_transaction()` stays true; client code must call `rollback` (`relate_conn_rollback` in the C ABI).

| | Option A: keep (a deliberate, documented choice) | Option B: a failed statement rolls the whole transaction back |
|---|---|---|
| Rust / C ABI | Unchanged: the client calls `rollback` after an error. | `in_transaction()` is false after the error; a following `rollback` would answer `no transaction`, so clients that always call `rollback` in an error path must tolerate that. |
| Bolt | Unchanged: FAILED until `RESET`. | The failure ends the transaction; whether the session still waits for `RESET` is a protocol choice to make then. |
| HTTP | Unchanged: the transaction id stays valid until rolled back or expired. | The transaction id is gone after the error; a later run, commit or rollback on it answers the unknown-transaction reply. |
| A client written against today's behaviour | Nothing changes. | Client code that issues a corrective statement or `rollback` inside the same transaction after an error would see a changed reply; the engine behaviour is not backward compatible. |

Option B is a breaking change to public surfaces and would need its own follow-up change with escalation per the repository's public-surface rules. Neither option changes the isolation level.

## Alternatives considered

- **Serializable via SSI or read-set validation.** Rejected for now, on the grounds already recorded: it prices every read and needs abort and retry machinery beyond what first-committer-wins costs ([ADR-0015](./0015-optimistic-wal-commits.md), [ADR-0028](./0028-user-visible-transactions.md), [ADR-0439](./0439-commit-time-uniqueness.md)). It stays open as a later, separate decision.
- **Read committed.** Not offered. Every statement and every explicit transaction reads one pinned snapshot, and a lower level would remove a guarantee clients already rely on.
- **Silence.** Leaving the level implicit across four records. Rejected: the level is the contract users build on.

## Consequences

- Applications with cross-entity invariants must guard them with a common written entity, a constraint ([ADR-0439](./0439-commit-time-uniqueness.md)), or a retry loop that re-reads.
- The invariant record INV-TXN-1 in `docs/verification/invariants.md` states this level; its evidence stays `sampled`.
- Tested today: `explicit_txn_conflict_at_commit`, `explicit_txn_read_your_writes_and_isolation`, `a_second_connection_sees_only_committed_data_and_runs_its_own_transaction`, `explicit_txn_failed_requires_rollback` and `a_failed_transaction_refuses_the_connections_plain_statements_until_rollback` in `relate/relate/src/tests/txn.rs`; the Bolt failure test `a_deferred_failure_fails_the_transaction`; and the on-demand Elle lanes under Jepsen, which check histories against snapshot isolation and strong-session snapshot isolation (the counter and bank lanes also gate on serializable, because their reads are within their write sets).
- Not yet tested: a workload that asserts write skew is allowed. A follow-up test change would add one.
- Not specified here: real-time ordering across connections, and read-only transactions' behaviour beyond the access-mode refusal above.
