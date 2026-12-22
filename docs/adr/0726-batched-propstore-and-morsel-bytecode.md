---
type: adr
area: engine
claim: e6f248b55dc8f1f5e817bcec1a9988cfbe523b0d
name: 0726-batched-propstore-and-morsel-bytecode
status: proposed
tags:
  - executor
  - storage
  - perf
title: Batched property store and morsel bytecode evaluation
REFERENCES:
  - "[[adr/0468-soa-batch-substrate]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0665-vortex-columnar-property-store]]"
  - "[[adr/0703-vortex-store-preview-gate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
---

# ADR-0726: Batched property store and morsel bytecode evaluation

## Context

The engine read boundary dispatches property reads through [`PropStore`](../../relate/relate-executor/src/graph/prop_store.rs) ([ADR-0665](./0665-vortex-columnar-property-store.md)). While the default implementation serves point reads from compact in-memory MVCC version chains, columnar storage engines (such as the optional Vortex store, [ADR-0703](./0703-vortex-store-preview-gate.md)) store data in dense, typed columnar arrays.

However, the existing `PropStore` trait only exposed scalar point reads (`point`) and whole-label aggregate/equality lookups. As a result:
1. Candidate filtering in batch and morsel pipelines was forced to loop candidate-by-candidate through scalar `point` reads, causing repeated cache lookups, dynamic dispatch, and value conversions.
2. Predicate evaluation via `NodeBytecode` ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)) was executed candidate-by-candidate, unable to amortize property reads across chunks of candidates or leverage vectorized range filtering over columnar buffers.
3. Bespoke fast-path rungs (such as specialized scan-filter chains and aggregate ladders) accumulated custom kernels instead of running over a unified composable operator pipeline, conflicting with architectural goals to retire specialized rungs in favor of general morsel execution.

We need an engine-agnostic batched and masked property-read interface that unlocks columnar acceleration across scans, filters, and aggregations without coupling the executor layer to any specific columnar file format or external library.

## Decision

1. **Extend `PropStore` with four engine-agnostic batched and masked methods:**
   - `point_batch(&self, ts: u64, ids: &[NodeId], kid: u32, out: &mut [Option<Value>])`:
     Batched point read writing into a pre-sized caller slice. Default implementation loops `self.point`, while columnar stores populate `out` directly from row-indexed decoded column buffers with minimal locking. An entry of `None` signals a store miss and triggers transparent fallback to compact records for that node.
   - `filter_range(&self, ts: u64, ids: &[NodeId], kid: u32, op: BinaryOp, lit: &Value, mask: &mut [u64]) -> Option<()>`:
     Vectorized comparison filter over active bits in `mask`. When eligible, columnar stores evaluate `Eq`, `Neq`, `Lt`, `Lte`, `Gt`, and `Gte` directly across decoded typed columns (int, float, string, bool), clearing non-matching bits in `mask`. Guarantees atomic `None` semantics: on unsupported types, delta presence, incomparable/NaN cases, or evaluation error, `mask` is left unmodified and execution falls back cleanly to exact Cypher three-valued logic.
   - `folds_masked(&self, ts: u64, ids: &[NodeId], mask: &[u64], kid: u32, wants: &[PropFold]) -> Option<Vec<Value>>`:
     Evaluates extremum and count aggregations over the subset of `ids` matching `mask` at snapshot `ts`.
   - `grouped_counts_masked(&self, ts: u64, ids: &[NodeId], mask: &[u64], kid: u32) -> Option<Vec<(Value, u64)>>`:
     Computes grouped frequency counts `(value, count)` for distinct non-null values over the masked rows at snapshot `ts`.

2. **1024-Row Morsel Selection Bitmask (`SelectionMask`):**
   - Introduce `SelectionMask` sized to `BATCH_ROWS = 1024`, backed by a fixed stack array of `[u64; MASK_WORDS]` (`MASK_WORDS = BATCH_ROWS / 64`).
   - Provides zero-allocation bitmask manipulation: `all_set`, `empty`, `is_set`, `set`, `clear`, `count_ones`, and hardware-accelerated `iter_set` (using `tzcnt` and `blsr` instructions).
   - Keeps morsel execution cleanly bounded within the 256–1024 morsel band in [ADR-0468](./0468-soa-batch-substrate.md).

3. **Batched `PreparedBytecode::eval_batch`:**
   - Evaluates a compiled `NodeBytecode` program across candidate `NodeId`s in a single pass.
   - Fast-paths single-property comparisons directly via `ctx.graph.node_filter_range` (`PropStore::filter_range`).
   - For general boolean combinations, multi-property checks, or when range filtering declines, fetches required property columns in batch via `ctx.graph.node_prop_batch` (`PropStore::point_batch`) into reusable scratch buffers, evaluating the bytecode only over active rows in `mask`.
   - Preserves 100% exact Cypher three-valued logic (`true`/`false`/`null`) and immediate error propagation.

4. **Transparent Write-Overlay and Transaction Safety:**
   - Forwarding helpers on `ExecGraph` inspect uncommitted transaction state (`has_write_overlay()`).
   - If an uncommitted write overlay exists, operations fall back to the MVCC row store and scratch versions, ensuring uncommitted mutations are never bypassed.
   - When no write overlay is present, calls dispatch through the statement's resolved `PropStore` handle.

## Consequences

- The `exec/` layer remains 100% agnostic of Vortex and any external storage format, depending solely on the engine-internal `PropStore` trait and `Value` types.
- Scans with property predicates evaluate column reads in contiguous chunks of up to 1024 rows instead of paying per-row dynamic dispatch and map lookups.
- Sets up subsequent work to retire bespoke traversal and fold fast-paths in favor of the general morsel pipeline with masked operators.
