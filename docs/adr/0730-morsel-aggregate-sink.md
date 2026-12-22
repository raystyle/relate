---
type: adr
area: engine
claim: 1d670c25b46732b8b72d1a0e8d4ba189dc3bfe7e
name: 0730-morsel-aggregate-sink
status: proposed
tags:
  - executor
  - perf
  - memory
title: Composable morsel aggregate sink and retirement of bespoke agg_fold kernels
REFERENCES:
  - "[[adr/0036-fold-one-hop-aggregates]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0726-batched-propstore-and-morsel-bytecode]]"
  - "[[adr/0727-morsel-batched-multi-hop-pipeline]]"
---

# ADR-0730: Composable morsel aggregate sink and retirement of bespoke agg_fold kernels

## Context

Prior to this decision, MATCH clauses followed by aggregating RETURN projections were handled by a fragmented ladder of bespoke folding engines:
1. `agg_fold/one_hop.rs` (567 LOC): a bespoke single-hop aggregate fold evaluating per-hop offers into an `IndexMap` group table.
2. `agg_fold/path.rs` (926 LOC) and `agg_fold/plan.rs` (479 LOC): a fixed-length path fold compiler and recursive walker walking fixed 1-hop or 2-hop patterns into count accumulators or distinct sets.
3. `agg_fold/acc.rs` (200 LOC): ad-hoc streaming accumulator duplicates (`StreamAgg`, `DistinctAcc`).

This bespoke infrastructure incurred significant architectural and maintenance costs:
- **Duplicated execution rungs**: `one_hop.rs` and `path.rs` each hand-rolled their own traversal, binding maps, endpoint filtering, and group table maintenance, bypassing the general composable operator pipeline.
- **Per-tuple property access overhead**: Property lookups for aggregate functions (e.g. `count(n.prop)`, `sum(n.val)`) were performed scalar per candidate rather than leveraging batched column property scans via `PropStore::point_batch` ([ADR-0726](./0726-batched-propstore-and-morsel-bytecode.md)).
- **Violations of streaming modularity**: `one_hop.rs` required allowlisting in `testing/xtask/row_vec_allowlist.txt` due to eager row materialization in `finish`.
- **Code bloat**: Over 2,170 LOC were dedicated solely to specialized aggregate fold rungs.

With the landing of the bounded morsel pipeline ([ADR-0727](./0727-morsel-batched-multi-hop-pipeline.md)), the engine gained a composable `MorselChunk` execution substrate operating on bounded morsels of at most 1024 rows.

## Decision

1. **Composable `MorselSink` Trait**:
   - Define `MorselSink` in `morsel_pipeline.rs`:
     ```rust
     pub(crate) trait MorselSink {
         fn halted(&self) -> bool { false }
         fn remaining_want(&self) -> Option<usize> { None }
         fn consume(&mut self, ctx: ExecCtx<'_>, chunk: &MorselChunk) -> Result<()>;
     }
     ```
   - Parameterize `PipelineRunner::execute` with `&mut dyn MorselSink`, allowing arbitrary operators to consume columnar morsels without modifying pipeline internals or growing `morsel_pipeline.rs` beyond size limits.

2. **Composable Morsel Aggregate Sink (`exec/morsel_agg.rs`)**:
   - Introduce `AggregateSink` implementing `MorselSink`. It consumes primitive-ID `MorselChunk`s directly.
   - **Batched Property Extraction**: When group keys or aggregate expressions read node properties (`n.prop`), batch-extract properties into pre-allocated scratch buffers of capacity `BATCH_SIZE = 1024` via `ctx.graph.node_prop_batch` (`PropStore::point_batch`), eliminating per-row entity stub allocations.
   - **Unified Aggregators**: Support ungrouped and grouped `count(*)`, `count(slot)`, `count(slot.prop)`, `count(DISTINCT ...)`, `sum`, `avg`, `min`, `max`, and `collect`.
   - **Specialized Group Storage**:
     - Fast `IdMap<NodeId, ...>` integer table when grouping by a single `NodeId` slot.
     - General `IndexMap<Vec<GroupKey>, ...>` for property or multi-key groupings.
   - **Rigorous Memory Accounting ([ADR-0463](./0463-expression-allocation-budget.md))**:
     - Group table growth is accounted to both `WorkspaceCharge` and `RetainedTotal` before new buckets are inserted.
     - Distinct set payloads are charged on insertion.
     - Peak memory scales with the number of distinct groups, never with the total path count ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).

3. **Pattern Support**:
   - Handle single-pattern chains with 1 or 2 hops.
   - Handle comma-joined 1-hop patterns sharing a single node variable by lowering them into unified 2-hop patterns.
   - Patterns with 3 or more hops or variable length decline to `try_fold_morsel_count` or the general matcher.

4. **Retirement of Bespoke Folds**:
   - Delete `exec/agg_fold/one_hop.rs` (-567 LOC), `exec/agg_fold/path.rs` (-926 LOC), `exec/agg_fold/plan.rs` (-479 LOC), and `exec/agg_fold/acc.rs` (-200 LOC).
   - Remove `exec/agg_fold/one_hop.rs::finish` from `testing/xtask/row_vec_allowlist.txt`.
   - Update `match_folds.rs` to route single-hop default rungs through `try_fold_morsel_agg`.

## Consequences

- **Net Code Reduction**: Over 2,170 LOC of bespoke, specialized fold kernels deleted.
- **Architectural Unification**: Aggregation over path patterns executes through the shared `morsel_pipeline` and `NodeBytecode::eval_batch` substrate rather than ad-hoc search loops.
- **Performance**: Property lookups during aggregation execute via SIMD/batch vector lookups rather than scalar entity materialization.
- **Zero Regressions**: 100% test parity preserved across all existing aggregate, profiling, memory, and differential suites.
