---
type: adr
area: engine
claim: e14dcbd6f00db2684cebc320aced5fbe7a823b70
date: 2026-11-29
deciders: Relate maintainers
name: 0725-composable-hash-join-and-semimasker
status: proposed
tags:
  - executor
  - pattern-matching
  - perf
title: Composable HashJoin and SemiMasker SIP
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0701-hub-join-cost-gate]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
  - "[[adr/0722-composable-expand-into]]"
SUPERSEDES:
  - "[[adr/0713-multiplicity-semi-join]]"
---

# 0725: Composable HashJoin and SemiMasker SIP

## Context

Two-pattern comma joins through shared node variables frequently suffer from
asymmetric selectivity: expanding side B once per side A row incurs quadratic
traversal work when side A is broad, while full side-B enumeration wastes time on
candidates whose join keys never match side A. The predecessor `hub_join`
([ADR-0701](./0701-hub-join-cost-gate.md)) restricted joins to single 1-hop patterns
sharing exactly one hub node and buffered all probe rows into memory. Meanwhile,
[ADR-0713](./0713-multiplicity-semi-join.md) proposed a bespoke semi-join rung for
filter-only patterns.

## Decision

Generalize `hub_join` into a composable `HashJoin` operator featuring sideways
information passing (SIP) via `SemiMask`, and subsume both `hub_join` and ADR-0713:

1. **Multi-hop and multi-key join support:** Lift 1-hop and single-hub constraints.
   Support fixed-length patterns of arbitrary hop count sharing $\ge 1$ node variable
   via composite `JoinKey` (`Single(NodeId)` or `Multi(Vec<NodeId>)`).
2. **Dense bitset SemiMask SIP:** Construct a `SemiMask` over the primary join variable
   from side A. Use a dense bitset over `[min_id..=max_id]` ($\le 1\text{ MiB}$,
   0.125 B/node) or compact `IdSet` fallback. Push `SemiMask` into side B's `FarProbe`
   prefilter, rejecting non-matching candidates early in $O(1)$.
3. **Multiplicity-only build mode (subsuming ADR-0713):** When side A's non-join
   variables are unused downstream, store only `u64` match counts in
   `BuildTable::Multiplicity` (16 B/key, zero `Row` materialization), emitting probe
   rows $k$ times to preserve bag semantics. Downstream reads select `BuildTable::Rows`.
4. **Streaming probe under memory bounds:** Retain side A's index charged under
   `WorkspaceCharge` ([ADR-0463](./0463-expression-allocation-budget.md)). Probe side B
   candidate-by-candidate into `RowStream::emitting`, never buffering probe rows into an
   unbounded `Vec<Row>` ([ADR-0555](./0555-operators-stream-rows-never-accumulate.md)).
5. **No new predicate compiler:** Reuse `NodeBytecode` ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)),
   `residual_ok`, and `UsedRels` relationship-uniqueness checks.
6. **PROFILE metrics:** Track `HashJoinBuildRows`, `HashJoinProbeRows`, and
   `SemiMaskRejected`, emitted as a group on the wire only when `build_rows > 0`.

## Alternatives considered

- **Separate multiplicity semi-join operator:** Rejected; a unified `HashJoin` with
  `BuildTable::Multiplicity` avoids adding bespoke rungs.
- **Unbounded probe collection:** Rejected; buffering probe rows violates ADR-0555.

## Consequences

- Expresses multi-hop, multi-key, and filter-only joins via composable physical operators.
- Subsumes `hub_join` and ADR-0713 without increasing total dispatch rungs.
- Real `PROFILE` metrics report build, probe, and SIP rejection tallies.
