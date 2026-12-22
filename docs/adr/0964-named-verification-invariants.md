---
type: adr
area: infra
claim: 9878a437c45e1832b5585e9eb0024ad0509d2125
date: 2026-12-20
deciders: Relate maintainers
name: 0964-named-verification-invariants
status: accepted
tags:
  - ci
  - conformance
  - testing
title: One registry of named invariants; every invariant has one home, a stable id and an evidence class
REFERENCES:
  - "[[adr/0002-cypher-25-semantic-target]]"
  - "[[adr/0056-opencypher-tck-language-contract]]"
  - "[[adr/0077-embedded-durability-boundary]]"
  - "[[adr/0665-vortex-columnar-property-store]]"
  - "[[adr/0666-specialized-path-change-verification]]"
  - "[[adr/0677-vortex-publish-closure]]"
  - "[[adr/0703-vortex-store-preview-gate]]"
  - "[[adr/0825-formal-verification-query-engine-invariants]]"
---

# 0964: One registry of named invariants; every invariant has one home, a stable id and an evidence class

## Context

The engine's correctness rests on a small number of top-level properties:
recovery reproduces the durable state, checkpoint publication precedes WAL
recycling, durability per mode ([ADR-0077](./0077-embedded-durability-boundary.md)),
snapshot visibility, index order agreeing with evaluation order, bounded
statement memory, surface-independent caps, surface parity, and conformance
to the Cypher contract ([ADR-0002](./0002-cypher-25-semantic-target.md),
[ADR-0056](./0056-opencypher-tck-language-contract.md)).
Today these properties are stated in pieces across ADRs, module comments,
`docs/limitations.md` and test headers. Some pieces disagree, and none
says how strongly it is checked: an example test, a bounded model check and
a proof all read as "tested".

Most escaped defects fixed so far map to one of eleven such properties,
and for every one of them the strongest check in the tree samples the
property rather than exhausting or proving it. Proposed verification work ([ADR-0825](./0825-formal-verification-query-engine-invariants.md))
needs a fixed target to name.

## Decision

1. **One registry.** `docs/verification/invariants.md` is the single
   registry of top-level invariants; one not in it is not top-level.
2. **Stable ids.** Each invariant has an id `INV-<AREA>-<n>`, never
   reused or renumbered; a withdrawn invariant keeps its row, so marked.
3. **One home.** Each invariant has exactly one home: a spec (a model
   checked by kla, Quint or TLA+), a contract (an accepted ADR or a named
   rule in the repository's agent contract), or a type that makes a
   violation unrepresentable. Until it has one, the row says "none yet"
   and names the target home. Other documents point to the home; they do
   not restate the invariant.
4. **References by id, from now on.** No test or gate carries an
   invariant id yet. From this decision, a new test, model, proof or gate
   that serves an invariant names its id, so a failure names the
   invariant it broke; an existing check gains the id when it is next
   changed. No gate enforces the reference; until one does, the
   registry row is the index from invariant to checks.
5. **Evidence class.** Each row carries exactly one class for the
   statement as written: `unbounded proof`, `bounded-exhaustive`,
   `sampled`, or `none yet`. A check of a neighbouring property does not
   raise it. Each row also states its scope per write mode, trusted base,
   checks with paths and bounds, gap, and governing ADRs.
6. **Changing the registry needs an ADR.** Adding an invariant, changing a
   statement or scope, or moving its home is decided by an ADR. Recording
   a new check, a raised evidence class or a closed gap is a normal
   change to the table.
7. **Experimental Vortex code is excluded.** The Vortex columnar store and
   snapshot codec ([ADR-0665](./0665-vortex-columnar-property-store.md),
   [ADR-0677](./0677-vortex-publish-closure.md),
   [ADR-0703](./0703-vortex-store-preview-gate.md)) fall under no
   invariant and enter no new gate or baseline until that code is reworked
   and re-enters through its own ADR naming the invariants it meets.

## Alternatives considered

- **Keep invariants in the ADRs that introduced them.** Rejected: an ADR
  is immutable once accepted and records one decision; an invariant spans
  several decisions and its evidence changes as checks land.
- **A per-crate invariant list.** Rejected: most invariants cross crates
  (durability, caps), so the list would split one fact.
- **Two evidence classes, tested and proven.** Rejected: it hides the
  difference between bounded exhaustion and sampling, which decides the
  next check.

## Consequences

- A gap with no planned check stays visible, and the table shows that no
  invariant is proved or exhausted today: raising a class is measurable.
- The registry decides no dialect question. Its conformance row restates
  the accepted contract (live Neo4j under `CYPHER 25`, the TCK floor) and
  records a written oracle ordering and a register of deliberate
  deviations as target artifacts, for a dialect ADR to decide.
- The duty of [ADR-0666](./0666-specialized-path-change-verification.md)
  for specialized paths is one invariant row, not a parallel rule.
