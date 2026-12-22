---
type: adr
area: engine
claim: fd5df4ba09ede0febed1ee011f244af4a1d5772a
date: 2026-12-13
deciders: MemoryDB maintainers
name: 0914-cached-physical-execution-plan
status: accepted
tags:
  - executor
  - performance
  - preview
title: Opt-in cached physical execution plan behind the physical-plan preview row
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0682-engine-batch-consumer]]"
  - "[[adr/0687-plan-cache-token-footprint-invalidation]]"
  - "[[adr/0703-vortex-store-preview-gate]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
---

# 0914: Opt-in cached physical execution plan behind the physical-plan preview row

## Context

The plan cache ([ADR-0687](./0687-plan-cache-token-footprint-invalidation.md))
caches the bound `LogicalPlan` AST, its token footprint, and precomputed
admission facts. On every warm cache hit, however, `relate-executor` still
re-interprets that `LogicalPlan` from scratch: walking the AST to declare
binding names and mutation flags, inspecting match folds, constructing
`SinkProjection` and `ProjectionClass`, stepping through the match operator
ladder, compiling `NodeBytecode`, resolving index candidates against the
schema, and passing rows through string-keyed `Row` / `RowSchema` structures.

CPU sampling and deterministic allocation profiling of warm cache hits show
that after removing admission, lock, and binding overhead, roughly 86% of
remaining Rust CPU time on sub-millisecond reads (`RETURN 1`, single-node
indexed point lookups) is spent inside this per-call `LogicalPlan`
re-interpretation and row-map assembly. Because the existing interpreter is
battle-tested across the full openCypher TCK and every clause combination, we
need an opt-in path to build, validate, and benchmark a cached physical
execution plan without disturbing default execution.

## Decision

Introduce an opt-in, immutable, cacheable `PhysicalPlan` in `relate-executor`,
gated behind a new preview feature row **`physical-plan`**, cached alongside
`LogicalPlan` in `PlanCache`, and falling back cleanly to the existing
`LogicalPlan` interpreter for any shape not yet lowered.

1. **Preview gate (`PreviewFeature::PhysicalPlan`, `"physical-plan"`)** —
   Add `PhysicalPlan` to the preview registry ([ADR-0371](./0371-preview-feature-gating.md))
   with `[GateSite::GatedElsewhere]`, following the non-syntax engine-internal
   exception established by `vortex-store` ([ADR-0703](./0703-vortex-store-preview-gate.md)).
   It is toggleable through `RELATE_PREVIEW=physical-plan`, `OpenOptions.preview`,
   store config ([ADR-0719](./0719-store-committed-config-file.md)), CLI
   `--preview physical-plan`, and Python `preview="physical-plan"` without
   changing query text. Default is off; while disabled, `PhysicalPlan` is never
   compiled and the existing interpreter runs unchanged.

2. **Cache ownership & invalidation** —
   Store `Option<Arc<PhysicalPlan>>` in `PlanCache`'s `EntryHandles`, carry it
   through `AdmittedPlan` onto `ExecRequest::physical`, and compile it once at
   cache compile/re-plan time under the admission read guard when
   `PreviewFeature::PhysicalPlan` is enabled. Existing `PlanStamps`
   (`token_epoch` on DDL/index/graph-replace) and `PlanFootprint` (absent tokens
   and cardinality drift per [ADR-0687](./0687-plan-cache-token-footprint-invalidation.md))
   invalidate and rebuild `PhysicalPlan` atomically whenever `LogicalPlan`
   re-plans. `PhysicalPlan` stores only immutable token/index identifiers and
   probes `ExecGraph` at the pinned snapshot timestamp at runtime.

3. **Composable physical operator pipeline (v1 scope)** —
   `PhysicalPlan` is a pre-resolved tree of composable physical operators over
   fixed integer slot frames (`&[SlotValue]` holding `NodeId` or `Value`) rather
   than string-keyed `Row`s:
   - `ConstantProject`: evaluates pure `RETURN` projections (literals, params,
     or general expressions) directly into output cells.
   - `NodeIndexSeek`: probes a compile-time-verified `(label, property_key)`
     index at runtime using a literal or parameter value without constructing a
     `BTreeMap<String, Value>` per call.
   - `NodeScan`: scans committed visible nodes (by label or all nodes).
   - `Filter`: evaluates a compile-time-compiled [ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)
     `NodeBytecode` against the node slot — reusing the existing bytecode
     compiler and evaluator verbatim with zero new predicate compiler.
   - `Project`: evaluates output expressions (`Literal`, `Param`, direct
     `NodeProp` via `node_prop_resolved` without `Arc<Node>` materialization,
     `NodeSlot`, or `General(Expr)` delegating to the general evaluator).
   - `Limit`: applies constant `SKIP` / `LIMIT` bounds while streaming.

   Execution supports both materialized (`execute_read_at`) and batch-streamed
   (`execute_read_streaming_at`, [ADR-0682](./0682-engine-batch-consumer.md))
   read paths in bounded batches (`BATCH_ROWS`), preserving cancellation checks,
   workspace accounting, and result-expansion guards.

4. **Clean fallback & progressive subsumption** —
   `try_compile_physical` returns `Option<PhysicalPlan>`. Any statement outside
   the supported composable operator set — writes, DDL, `PROFILE`
   (`plan_metrics.is_some()`), pending transaction scratch writes, `OPTIONAL
   MATCH`, `ORDER BY`, aggregates, `DISTINCT`, `UNION`, `NEXT`, `CALL`,
   multi-pattern joins — returns `None` and executes through the existing
   `LogicalPlan` interpreter untouched.

   Regarding the executor fast-path gate:
   - *(a) Why existing per-call operators cannot eliminate the floor*: the
     existing composable operators (`Scan`, `Filter`/`NodeBytecode`, `Expand`,
     `Project`) are re-derived from `LogicalPlan` AST on every cache hit inside
     `run_clause_loop` and `run_match_operator_ladder`, paying per-call AST
     walks, schema/index lookup, bytecode compilation, and `RowSchema`
     construction.
   - *(b) Subsumption path*: `PhysicalPlan` is not a bespoke single-query
     fast-path rung; it is a general composable physical plan layer meant to
     expand across `Expand`, `ExpandInto`, `HashJoin`, and `Aggregate` and
     eventually replace per-call `LogicalPlan` interpretation and bespoke
     match-ladder rungs once validated across the full conformance suite.
   - *(c) Predicate compiler confirmation*: `PhysicalPlan` introduces no new
     predicate or expression compiler; `Filter` reuses [ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)
     `NodeBytecode` and general expressions delegate to `relate-executor`'s
     existing evaluator.

## Alternatives considered

- **Replace the `LogicalPlan` interpreter in place without a preview gate.**
  Rejected: risky for a foundational executor refactor; an opt-in gate lets us
  run differential parity tests and same-VM A/B benchmarks before expanding
  coverage or flipping the default.
- **Process-only diagnostic environment variable (outside `RELATE_PREVIEW`).**
  Rejected: `RELATE_PREVIEW` already integrates with `OpenOptions`, CLI
  `--preview`, Python `preview=`, and benchmark runners with a single registry
  row and zero per-surface plumbing.
- **Add another specialized fast-path rung inside `run_match_operator_ladder`.**
  Rejected: violates the composable-operator direction and would still pay the
  `begin_statement_entry` / `run_clause_loop` / `exec_match_arm` / `RowSchema`
  overhead on every call.

## Consequences

- Default behavior and memory footprint are unchanged when `physical-plan` is
  not enabled.
- Enabling `RELATE_PREVIEW=physical-plan` allows direct A/B benchmarking and
  differential testing (flag off vs. flag on) across Rust, CLI, and Python.
- `PlanCache` entries carrying a `PhysicalPlan` account for its estimated bytes
  in the plan cache memory budget.
- Future PRs can lower additional composable operators (`Expand`, `ExpandInto`,
  `HashJoin`, `Aggregate`, `TopK`) into `PhysicalPlan` incrementally behind the
  same gate.
