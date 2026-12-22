---
type: adr
area: engine
claim: 86d06a6f56aa9cd9cd76da0cafe985e13827ecf2
date: 2026-12-10
deciders: Relate maintainers
name: 0871-profile-peak-working-set-per-operator-and-statement
status: accepted
tags:
  - executor
  - memory
  - observability
title: PROFILE reports peak working-set bytes per operator and per statement
REFERENCES:
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0345-plan-surface-alignment-cli-bolt-http]]"
  - "[[adr/0348-profile-metric-fields-db-hits-memory-bytes]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0654-profile-expression-memo-counters-and-bytes]]"
---

# 0871: PROFILE reports peak working-set bytes per operator and per statement

## Context

[ADR-0555](./0555-operators-stream-rows-never-accumulate.md) establishes that
operators stream rows or bounded batches and that peak working-set memory is
observable so regressions to unbounded accumulation surface as numbers rather
than only as refusals at a configured memory cap or hand-run RSS samples.

Today, the executor already meters retaining containers (group tables, distinct
sets, sort/top-k buffers, hash-join build sides, retained row vectors, and
parallel worker sinks) through `WorkspaceCharge` and `TokenLedger`
([ADR-0463](./0463-expression-allocation-budget.md)). However, two observability
gaps remain:

1. `ClauseMetrics::memory_bytes`
   ([ADR-0348](./0348-profile-metric-fields-db-hits-memory-bytes.md)) measures
   only a clause's materialized output rows — zero for streamed operators and
   blind to internal breaker state held while an operator runs.
2. `TokenLedger::peak_bytes` is recorded only when a statement runs under an
   installed admission pool (`PeakPool`), and it reports only a single
   statement-level quantum-rounded figure (`token_estimate.peak_logical_bytes`),
   with no per-operator attribution.

As a result, memory-boundary tests must configure tight caps and assert
refusal/non-refusal instead of asserting an operator's working-set figure, and
users profiling a query cannot see which operator held the peak working set.

## Decision

1. **Source of truth: existing retaining-container charges.** Peak working-set
   figures are derived solely from the existing
   [ADR-0463](./0463-expression-allocation-budget.md) `WorkspaceCharge` /
   `TokenLedger` accounting — never from OS RSS sampling and never by adding a
   parallel byte meter. Unrounded logical bytes are reported so small bounded
   working sets are not obscured by the 4 KiB reservation quantum.
2. **Existing metrics keep their exact meaning.** `memory_bytes`
   ([ADR-0348](./0348-profile-metric-fields-db-hits-memory-bytes.md)),
   `expression_built_bytes`, and `memo.bytes`
   ([ADR-0654](./0654-profile-expression-memo-counters-and-bytes.md)) are
   unchanged. Peak working set is an additive metric beside them.
3. **Two scopes: per-operator and per-statement.**
   - **Per-operator (`peak_working_set_bytes`)**: for each profiled clause or
     operator, the high-water mark of workspace bytes charged above the
     clause's entry baseline (`max(0, current_bytes - entry_bytes)`) observed
     while that clause was executing (including scoped parallel workers sharing
     the coordinator's `TokenLedger`). Measuring above the entry baseline
     prevents an upstream breaker's retained output from being misattributed to
     a downstream streamed operator: a streamed operator following a 1 MiB
     breaker reports its own bounded batch working set, not 1 MiB.
   - **Per-statement (`statement_peak_working_set_bytes`)**: attached at the
     plan root, reporting the statement-wide `TokenLedger::peak_bytes` across
     the entire execution (capturing overlapping live state across clauses).
4. **Always populated under `PROFILE`, zero cost when `PROFILE` is off.**
   - When `PROFILE` runs on a statement with no admission pool configured, the
     executor installs an unbounded tracking-only `TokenLedger` for that
     statement so `WorkspaceCharge` updates populate both per-operator and
     per-statement peaks.
   - When `PROFILE` is off and no admission pool is installed, no ledger is
     installed and `WorkspaceCharge` remains a no-op.
   - When an admission pool is already installed, tracking the active clause's
     baseline and peak adds two integer operations inside the existing ledger
     update path.
5. **Wire and surface alignment.** Following
   [ADR-0344](./0344-query-plan-node-tree-and-per-operator-metrics.md),
   [ADR-0345](./0345-plan-surface-alignment-cli-bolt-http.md), and
   [ADR-0654](./0654-profile-expression-memo-counters-and-bytes.md), the fields
   are additive and presence-only-when-nonzero on `PROFILE` nodes (never emitted
   on `EXPLAIN` plans):
   - `peak_working_set_bytes`: optional `u64` on `ClauseMetrics` / plan wire,
     emitted when `> 0`.
   - `statement_peak_working_set_bytes`: optional `u64` on the root plan node,
     emitted when `> 0`.
   - CLI table (`relate-formatter`): adds a `Peak Working Set` column rendered
     by default only when at least one operator in the plan reports a nonzero
     `peak_working_set_bytes`, matching the conditional-column convention of
     `Memo` ([ADR-0654](./0654-profile-expression-memo-counters-and-bytes.md)).
   - All surfaces exposing the structured plan (Rust, C ABI plan JSON, Python,
     JS/Java/Go/Swift/.NET clients, HTTP `profiledQueryPlan`, Bolt `profile`,
     MCP/CLI) carry the fields in the same implementation PR, with matching
     spec and reference updates.
6. **Staged landing.** This ADR lands `proposed` ahead of implementation; the
   implementation PR flips it to `accepted` alongside the ledger plumbing,
   surface wiring, CLI column, docs, and memory-shape assertions proving
   streamed operators report `O(batch)` peak working set independent of input
   cardinality while declared breakers report their retained state.

## Alternatives considered

- **Fold peak working set into `memory_bytes`.** Changes the accepted meaning
  of `memory_bytes` (output materialization) and breaks existing plan-shape
  assertions. Rejected.
- **Report only statement-level `peak_logical_bytes`.** Already exists on
  `token_estimate` when an admission pool is active, but fails to identify
  which operator in a multi-clause pipeline accumulated unbounded state.
  Rejected.
- **Measure absolute `current_bytes` during each clause instead of delta above
  clause entry.** Misattributes an upstream breaker's live output to every
  downstream streamed operator, making streamed operators appear to scale with
  upstream state. Rejected.
- **Sample process RSS per operator.** Noisy under concurrency, includes
  allocator fragmentation and unrelated threads, and is non-deterministic in
  tests. Rejected.
- **Always install a tracking ledger even when `PROFILE` is off.** Adds
  unnecessary synchronization on every `WorkspaceCharge` in unprofiled,
  uncapped queries. Rejected.

## Consequences

- `PROFILE` directly surfaces working-set regressions per operator and per
  statement without requiring a tight cap refusal or external RSS tooling.
- Memory-boundary tests for [ADR-0555](./0555-operators-stream-rows-never-accumulate.md)
  can assert bounded `peak_working_set_bytes` directly on streamed operators
  and exact retained peaks on declared breakers.
- Any retaining container that forgets to register a `WorkspaceCharge`
  ([ADR-0463](./0463-expression-allocation-budget.md)) remains invisible until
  charged; this ADR strengthens the incentive to keep all breakers charged
  through the single canonical ledger.
