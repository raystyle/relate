---
type: adr
area: engine
claim: 1c49d7e6e32161d44fcef6b3c40e82e865f71809
name: 0901-conditional-branches-render-as-plan-children
status: accepted
tags:
  - executor
  - observability
title: "A conditional statement's branches render as plan children, and a plain CALL { … } body may follow"
REFERENCES:
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0345-plan-surface-alignment-cli-bolt-http]]"
  - "[[adr/0381-agent-native-plan-schema]]"
  - "[[adr/0681-in-transactions-plan-observability]]"
---

# 0901: A conditional statement's branches render as plan children, and a plain `CALL { … }` body may follow

## Context

`EXPLAIN WHEN … THEN … ELSE …` renders one `Conditional` operator with no
children. Each branch is a whole query, so the plan hides what the
statement reads and writes: a client that gates a read-only tool on the
plan (walking the operator tree for `Create`, `Merge`, `Set`, …) cannot
tell a read-only conditional from one that writes, and refuses or admits
the wrong statements. Neo4j renders the branch operators beneath the
conditional operator.

[ADR-0681](./0681-in-transactions-plan-observability.md) already renders a
batched `CALL { … } IN TRANSACTIONS` body as children of its `CallSubquery`
node: the body's stages are built by the one stage assembler and carry the
body role (the wire's `BodyOf` argument naming the parent), so the
executed-children walks skip them and PROFILE never double-counts the work
the parent's record already covers. That ADR left a plain `CALL { … }`
opaque and named widening it "a separate decision".

## Decision

1. **A conditional's branches are its plan children.** Each `WHEN`
   branch's query, in written order, then the `ELSE` query when present,
   is built with the same stage assembler and attached as a body-role
   child of the `Conditional` node. A top-level conditional has no
   data-flow child, so its children are exactly the branches. The
   `Conditional` details (`N branch(es), ELSE`) are unchanged. EXPLAIN
   and PROFILE both show the tree; branch children carry no metrics of
   their own, the `Conditional` record stays the clause's measurement,
   and the pre-order `Id` numbering covers the deeper tree.

2. **Separable: a plain `CALL { … }` body renders the same way.** The
   body of a non-batched `CALL { … }` (and `OPTIONAL CALL`) becomes a
   body-role child behind the data-flow child, through the same
   assembler. The gate hole is identical: a `CALL { CREATE … }` is as
   invisible to a plan walk as a conditional branch. [ADR-0681](./0681-in-transactions-plan-observability.md)
   deferred this for scope, not for a reason against it. This decision
   stands or falls alone; dropping it leaves decision 1 whole and plain
   `CALL` opaque.

3. **The plan document stays `v1`.** Children appear where a node had
   none; no field, role or wire argument is new. A consumer that treats
   a node's first child as its data-flow input is unaffected: where a
   clause has a data-flow child it stays first, and body children carry
   the `BodyOf` marker (a top-level conditional has no data-flow child,
   so its children are the branches alone).

## Consequences

- A plan-based gate sees a write in any branch (and, under decision 2, in
  any `CALL` body) without re-parsing the statement.
- Statements with a conditional (and, under decision 2, a plain `CALL`)
  show a larger plan; `Id` values after the new nodes shift, so a
  consumer that pinned ids of such a plan re-reads them.
- Under decision 2, notifications derived from body clauses (an eager
  aggregation, a cartesian body pattern) stage with the body nodes and
  surface for plain `CALL` statements as ADR-0681 already does for
  batched bodies — existing statements may gain notifications.
- Documentation in the plan spec of every surface that shows plans, the
  bundled skill references, and the recorded docs examples change with
  the implementation.

## Alternatives considered

- **A read/write summary field on the plan.** A gate-specific second
  statement of what the operator tree already says; it would drift from
  the tree and answer only the one question.
- **A synthetic operator per branch carrying the `WHEN` predicate.**
  Adds operators with no execution counterpart; the predicate is already
  in the echoed statement and can be added later without a shape change.
