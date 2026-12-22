---
type: adr
area: engine
claim: bd925bdef7e7bb27079aee88ca2115e6455ca925
date: 2026-12-06
deciders: Relate maintainers
name: 0797-existence-constraints-are-checked-at-commit
status: accepted
tags:
  - constraints
  - transactions
title: An explicit transaction checks property-existence constraints at its commit
REFERENCES:
  - "[[adr/0028-user-visible-transactions]]"
  - "[[adr/0172-incremental-constraint-validation]]"
---

# 0797. An explicit transaction checks property-existence constraints at its commit

## Context

[ADR-0172](./0172-incremental-constraint-validation.md) validates constraints after every write statement over the
redo slice that statement appended. [ADR-0028](./0028-user-visible-transactions.md) gives a connection an explicit
transaction whose statements share one write overlay and commit once. The two
together reject a property-existence violation at the statement that writes
it, inside the open transaction.

Neo4j does not. In an explicit transaction a write that leaves a node or
relationship without a `REQUIRE x.prop IS NOT NULL` property succeeds; later
statements of the transaction read the violating row (an aggregation skips its
null, a property read returns null), a later statement can repair it
(`SET a.prop = 123`), and only the commit verifies the constraint. A commit
over an unrepaired violation fails.

## Decision

An explicit transaction defers the plain property-existence constraint
(`ConstraintType::Exists`, node or relationship) to its commit:

- At each statement boundary of the user's transaction the existence check
  still reads the statement's slice, but a violation it finds is not raised:
  the scratch records that the commit owes the check. A transaction that
  never violated owes nothing.
- At commit, before anything is drained, a scratch that owes the check
  re-validates every existence constraint over its own overlay — the live
  entities of the constraint's label or type, constraints in name order, ids
  ascending, first failure wins, with the constraint's own error text. A
  violation ends the transaction: it rolls back and the error is returned. A
  scratch that saw no deferred violation walks nothing.

Unchanged:

- Auto-commit statements and the pipelined write batch check at the
  statement, as before.
- Uniqueness, node-key, property-type and label constraints stay
  statement-time inside a transaction. A key constraint's existence half is not
  deferred: the kind keeps one check.
- A constraint created inside the transaction over data that already violates
  it fails at its own statement, as a creation failure, and a constraint the
  committed catalog gained since the transaction began is re-checked at the
  statement boundary (ADR-0174), not deferred.

## Consequences

- A statement-time existence error inside an open transaction becomes a
  commit-time error. Callers that relied on the early failure see it at
  `commit`.
- The commit's re-check is a walk of each existence constraint's entities, paid
  only by a transaction that violated one at some statement (even if it later
  repaired it). `commit` takes no cancellation token, so the scan is not
  cancellable; it is bounded by the constrained label's or type's cardinality.
- Refines ADR-0172's statement boundary for explicit transactions only.

## Later references

The commit's re-check is no longer an unmetered scan that `commit` cannot
stop. It runs under the commit's cancellation token ([`Connection::commit_cancellable`],
and `Connection::commit`'s own token armed with the connection's statement
deadline, ADR-0692), polled per entity as ADR-0111 specifies, and its id list
is charged to the workspace ledger (ADR-0463), so a small pool refuses the
scan with the resource error. A cancelled or timed-out re-check ends the
transaction exactly as a violation does: it rolls back and returns the error,
and nothing durable has been decided. A retryable resource refusal, at
admission or mid-scan, leaves the transaction open: the scan only reads the
overlay, so the commit can be retried once the pool frees (ADR-0333). Only the
re-check is cancellable:
once the redo is drained the WAL flush is the commit's point of no return. The
decision, the order of the constraints and the error text are unchanged.
