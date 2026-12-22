---
type: adr
area: cli
claim: c5515cb6b2c413800c36d818ab57609be66b6fc2
date: 2026-12-09
deciders: Relate maintainers
name: 0849-safe-mode-refuses-whole-store-write
status: accepted
tags:
  - agents
  - security
title: Safe mode refuses an unfiltered whole-store match that feeds a write
REFERENCES:
  - "[[adr/0477-safe-mode]]"
---

# 0849: Safe mode refuses an unfiltered whole-store match that feeds a write

## Context

[ADR-0477](./0477-safe-mode.md) refuses an unbounded read but exempts write
tails by design: `MATCH (n) WITH n SET …` and `MATCH (n:Temp) DELETE n` are
ordinary statements, and a rule over every write tail would make safe mode
unusable. The exemption has a hole at its narrowest end: `MATCH (n) DETACH
DELETE n` and `MATCH (n) SET n.x = 1` select **every node in the store** and
pass, because a write tail is never read as a read. On a markdown-backed store
that deletes or rewrites every note. It is the same agent-typical shape
the mode exists to catch — confidently written, destructive, unrecoverable
without a backup — and the one a human almost never means.

## Decision

Safe mode gains a **further guardrail**, on by default wherever `safe_mode` is on
and selectable like the other two through the guardrail registry (ADR-0477 §2).

**Refused:** a non-optional `MATCH` whose pattern is a single node with no
label, no property map and no `WHERE` (inline or clause), whose variable is
not already bound by an earlier clause, **immediately followed** by a
`DELETE`, `DETACH DELETE`, `SET` or `REMOVE` clause that targets that
variable. Consecutive write clauses over the same variable are one tail.

**Exempt, by construction of that narrow form:** any label or property
constraint, any `WHERE`, any relationship in the pattern, a variable bound
earlier, and any clause between the `MATCH` and the write that is not itself
an updating clause (`CREATE`, `MERGE`, `FOREACH`, `DELETE`, `SET`, `REMOVE` continue
the tail) — so
`MATCH (n) WITH n LIMIT 10 DELETE n` and `MATCH (n) MATCH (n)-[:R]->() DELETE n`
stay legal. The rule reads the clause list only; it cannot see store size and
does not try to.

**Error:** the existing `SafeModeViolation` token, raised the way
[ADR-0477](./0477-safe-mode.md) §3 records: a semantic error (CLI kind
`semantic` and exit 6, HTTP 400 with the semantic default `42000`, Bolt
`Neo.ClientError.Statement.SemanticError`), so no surface needs a new
mapping. The message names the shape and the remedy — add a label and a
`WHERE`, or reopen without `--safe` — and that it is a policy, not a database
limit.

## Alternatives considered

- **Refuse every write tail without `LIMIT`.** Rejected: `MATCH (n:Temp) DELETE n`
  is the routine cleanup shape, and ADR-0477 already established that a
  guardrail must be narrow.
- **A runtime row-count guard on the write.** Rejected here: it needs the
  store's size and a transaction-time decision, a different mechanism with its
  own failure modes; this ADR stays a front-end shape check beside its siblings.
- **Fold into the unbounded-read rule.** Rejected: the read rule asks for a
  `LIMIT`, and `LIMIT` is the wrong remedy for a write the operator wants over
  a labelled subset.

## Consequences

- A legitimate whole-store wipe needs a second statement form — a label, a
  `WHERE` that is true for every node, or a store opened without `--safe` —
  and the message says so.
- Safe mode stays opt-in; stores opened without it behave as before. The
  dialect, the plan and the TCK are unchanged.
- The guardrail is stated for nodes. A whole-store relationship write
  (`MATCH ()-[r]->() DELETE r`) is not covered: it deletes no nodes and the
  stores that matter keep their nodes, but the maintainers may widen the rule.
- Docs: the CLI, Bolt and Rust specs name the new shape beside the first two.

## Later references

- [ADR-1009](./1009-safe-mode-whole-store-write-follows-data-flow.md) replaces
  the clause-shape mechanism here with provenance analysis in the planner's
  clause-level semantic validation, covering writes through `WITH`, `UNWIND`,
  `FOREACH`, `CALL`, `UNION`, relationship patterns, dynamic labels, and
  procedure yields while keeping the goal and `SafeModeViolation` error
  contract unchanged.
