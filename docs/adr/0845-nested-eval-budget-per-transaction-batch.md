---
type: adr
area: engine
claim: bf4738f8273780058f81b55a75476980ae8825e8
date: 2026-12-09
deciders: Relate maintainers
name: 0845-nested-eval-budget-per-transaction-batch
status: accepted
tags:
  - budget
  - executor
  - wasm
title: The nested-evaluation budget restarts per IN TRANSACTIONS batch
REFERENCES:
  - "[[adr/0395-nested-evaluation-budget]]"
  - "[[adr/0669-in-transactions-batch-pass]]"
  - "[[adr/0670-nested-eval-budget-one-million]]"
---

# 0845: The nested-evaluation budget restarts per IN TRANSACTIONS batch

## Context

[ADR-0395](./0395-nested-evaluation-budget.md) bounds nested
clause-engine passes per top-level statement
([ADR-0670](./0670-nested-eval-budget-one-million.md): 1 000 000). The
counter restarts only at statement entry. A long
`CALL { … } IN TRANSACTIONS` loop whose body evaluates a per-node
`EXISTS` then behaves differently by engine:

- **Native and WASM disagree.** Native workers of the parallel read
  path ([ADR-0791](./0791-parallel-morsel-driven-execution.md)) each own a fresh
  counter, so their ticks are never summed and the same statement
  completes natively. WASM never runs parallel, so its single counter
  accumulates across every batch and refuses mid-loop (round 250 of 600
  at 2 000 nodes). Native passing is an accounting accident, not a
  decision.

## Decision

1. **Each IN TRANSACTIONS batch is its own budget window.** Every batch
   opens its window on the count its call started with — zero for a
   top-level call, the enclosing body's passes for a batched call inside
   a `WHEN`/`ELSE` arm — so a batch never erases an enclosing count. Compounding nesting inside one
   batch is bounded exactly as before; the bound across batches is the
   statement's other limits (memory, deadline, cancellation), not this
   budget. A batched load no longer spends one shared allowance across
   rounds, on any surface.

The budget refusal is already the statement's error under every
`ON ERROR` policy, never a reported row error; this decision keeps that
and a test pins it inside a single window.

## Consequences

- WASM and native agree on the statement above; the single-threaded run
  is the reference, so the parallel path's fresh worker counters no
  longer decide the outcome.
- The bound on total nested work across many batches is weaker. A
  statement that wants a hard total relies on the statement timeout and
  memory caps. Counting linear (non-compounding) `EXISTS` evaluations
  differently is left open.
