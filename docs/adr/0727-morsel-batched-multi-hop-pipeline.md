---
type: adr
area: engine
claim: 608c6b4d20c3a18a7e5ad8bee54aa6efa18e4d2f
name: 0727-morsel-batched-multi-hop-pipeline
status: proposed
tags:
  - executor
  - perf
  - memory
title: Morsel-batched composable multi-hop pipeline and retirement of chain kernels
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0468-soa-batch-substrate]]"
  - "[[adr/0473-contracted-traversal-kernels]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0722-composable-expand-into]]"
  - "[[adr/0726-batched-propstore-and-morsel-bytecode]]"
---

# ADR-0727: Morsel-batched composable multi-hop pipeline and retirement of chain kernels

## Context

Prior to this decision, multi-hop linear pattern traversals and counts were executed either by the general per-row walker or by bespoke traversal kernels: `chain.rs` and `chain_count.rs` ([ADR-0473](./0473-contracted-traversal-kernels.md)).

While these bespoke kernels demonstrated the latency advantage of unrolled columnar ID stages over per-row tuple materialization, their architectural limitations created technical debt:
1. **Hardcoded 4-hop cliff**: `chain.rs` and `chain_count.rs` hardcoded `MAX_CHAIN_HOPS = 4` using fixed-size arrays (`[Vec<NodeId>; 4]`). A pattern with 5 or more hops fell off an abrupt performance cliff to the recursive per-row walker.
2. **Intermediate stage accumulation**: Previous `Stage` buffers landed all surviving tuples for a hop in a single growing `Vec`, violating [ADR-0555](./0555-operators-stream-rows-never-accumulate.md)'s core streaming invariant ("Stream rows; never accumulate an unbounded result").
3. **Inability to handle cycles in the kernel**: When a pattern repeated a node variable (e.g., cycles such as `(a)-[:R]->(b)-[:R]->(c)-[:R]->(a)`), the matcher declined to the walker because the kernel could only perform unbound `Expand` hops and lacked `ExpandInto` ([ADR-0722](./0722-composable-expand-into.md)).
4. **Bespoke scalar predicate loops**: Each hop evaluated node predicates via scalar loops rather than reusing batched evaluation and SIMD/Vortex pushdown via `NodeBytecode::eval_batch` ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md), [ADR-0726](./0726-batched-propstore-and-morsel-bytecode.md)).
5. **Code duplication**: `chain.rs` (430 LOC) and `chain_count.rs` (35 LOC) maintained independent traversal loops, duplicated lineage checking, and separate early exit logic.

## Decision

1. **Composable Morsel Pipeline (`MorselChunk` & `morsel_pipeline.rs`)**:
   - Introduce `MorselChunk`, holding primitive columnar ID vectors (`nodes: Vec<Vec<NodeId>>` for `k + 1` node positions, `rels: Vec<Vec<RelId>>` for `k` relationship positions).
   - Support arbitrary fixed hop counts `k >= 1`, lifting the legacy 4-hop limit.
   - Enforce bounded execution: active rows per chunk are strictly capped at `BATCH_ROWS = 1024`.
   - Ensure peak memory stays `O(k * BATCH_ROWS)` regardless of total path count by streaming intermediate morsels depth-first.

2. **Memory Accounting ([ADR-0463](./0463-expression-allocation-budget.md))**:
   - Pre-allocate reusable stage buffers for `0..=k` once per pipeline execution.
   - Register total buffer memory with the statement's `WorkspaceCharge`, ensuring queries with constrained expression memory budgets refuse cleanly before exceeding memory bounds.

3. **Composable Operators**:
   - **`Scan`**: Feeds candidate `NodeId`s in `<= 1024`-row batches, applying start-node static label filters and `PreparedBytecode::eval_batch` via `SelectionMask`.
   - **`Expand`**: Expands tuples along the specified direction and relationship types, checking relationship uniqueness (`DifferentRelationships`) against prior rel columns in the row lineage. Evaluates target node predicates using batched bytecode evaluation and compacts active columns in place.
   - **`ExpandInto`**: When a target variable repeats an earlier bound node variable in the pattern (e.g. cycles and self-loops), executes an adaptive-degree probe (probing from the lower-degree endpoint) with O(1) endpoint verification.
   - **`Sink`**: Unified termination supporting `Count` (tallying surviving paths directly without row allocation), `Rows` (lazy materialization respecting `MatchCap` limits), and `Exists` (early exit on first witness).

4. **Retirement of Bespoke Kernels**:
   - Delete `relate/relate-executor/src/exec/kernels/chain.rs` and `relate/relate-executor/src/exec/kernels/chain_count.rs` (-465 net LOC).
   - Direct `match_clause.rs` and `match_folds.rs` to the new composable `morsel_pipeline.rs` while keeping `chain_tally.rs` intact for 2-hop factorized `O(E1 + E2)` counts.

## Consequences

- **Performance**: Eliminates the 4-hop cliff: 5-hop and 6-hop chains now execute via the vector-batched morsel pipeline.
- **Memory safety**: Memory consumption is strictly bounded to `O(k * 1024)` words; statements traversing millions of paths no longer materialize unbounded intermediate frontier vectors.
- **Architectural simplification**: Net deletion of legacy bespoke kernels; pattern execution unifies behind `NodeBytecode::eval_batch`, `SelectionMask`, and `ExpandInto`.
