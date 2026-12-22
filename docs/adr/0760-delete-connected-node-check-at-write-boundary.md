---
type: adr
area: engine
claim: 7b0780ddbca2f6b81c18ee7d0556a9ac3f6e667c
date: 2026-12-02
deciders: Relate maintainers
name: 0760-delete-connected-node-check-at-write-boundary
status: accepted
tags:
  - executor
  - write-path
  - semantics
title: A non-DETACH DELETE checks connected nodes at the write boundary, not at the delete
REFERENCES:
  - "[[adr/0209-batched-global-bulk-writes]]"
  - "[[adr/0676-delete-holds-its-input-whole]]"
  - "[[adr/0172-incremental-constraint-validation]]"
  - "[[adr/0210-call-in-transactions-batching]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
---

# ADR-0760: A non-DETACH DELETE checks connected nodes at the write boundary, not at the delete

## Context

A non-`DETACH` `DELETE` of a node that still has relationships fails with
`ConstraintVerificationFailed: DeleteConnectedNode`. The engine raised it
eagerly, at the node delete itself. Neo4j raises it when the
transaction's writes are verified, so a later clause of the same statement
may delete the relationships first: `MATCH (a)-[r]->(b) DELETE a DELETE r`
answers on Neo4j and was refused here, while the relationship-first
spelling `DELETE r DELETE a` answered on both.
[ADR-0676](./0676-delete-holds-its-input-whole.md) fixed the same
ordering problem inside one `DELETE` clause (relationships across the
whole clause before nodes) but left the check eager across clauses, and
[ADR-0209](./0209-batched-global-bulk-writes.md) preflights the eager
check for the batched bulk path.

## Decision

1. **The check is a commit-time check.** A non-`DETACH` node delete
   always removes the node; when the node still has visible
   relationships it is recorded in the write scratch's per-batch state.
   The write boundary every statement and every `CALL { … } IN
   TRANSACTIONS` batch closes with checks the recorded nodes first:
   one that still has a visible relationship fails the statement with
   the unchanged `DeleteConnectedNode` error and class. Success clears
   the record; failure keeps it, so the check fails again if retried.
2. **The error does not change shape.** Same message, same error kind,
   same class; the statement rolls back exactly as before. Only the
   point at which it is raised moves.
3. **One connectivity probe.** The write boundary and the bulk preflight
   ask the same overlay-visible question — does this node have a
   relationship this view did not delete — through one helper.
4. **The bulk preflight stays and stays exact.** An eligible batched
   non-`DETACH` delete names nodes only (mixed node and relationship
   targets are not eligible), so nothing later in that statement can
   repair a connected node; the preflight is the commit-time answer
   computed early, not an eager rule. Each batch, committing on its own,
   closes the same check before its commit, so a relationship a
   concurrent writer added after the preflight fails that batch — the
   mid-run failure ADR-0209 already documents.
5. **No buffering.** The record holds node ids, bounded by the nodes
   the batch deletes, the same order as the per-batch deleted set it
   sits beside; no rows are held for the check
   ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).

## Consequences

- `DELETE a DELETE r` over a node and its last relationship answers as on
  Neo4j; the relationship-first spelling, `DETACH DELETE`, and the
  plain still-connected refusal are unchanged.
- Between the node delete and the boundary, later clauses read the node
  as deleted while a relationship a row still binds stays deletable; the
  statement cannot commit a node with a live relationship, because the
  boundary refuses it.
- The overlay's node delete no longer returns an error; no caller can
  reintroduce the eager check through it.
