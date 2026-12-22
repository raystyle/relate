---
type: adr
area: engine
claim: 4971980e8bc7c123ec21b1a872f147202e46fc05
date: 2026-12-12
deciders: Relate maintainers
name: 0908-node-property-vectors-charge-real-capacity
status: accepted
tags:
  - memory
  - storage
title: A node's property vectors are charged for their real allocated capacity, not a length-only power-of-two model
REFERENCES:
  - "[[adr/0033-compact-live-records-typed-csr]]"
  - "[[adr/0042-graph-memory-limit]]"
  - "[[adr/0202-graph-floor-memory]]"
  - "[[adr/0529-inline-single-version-rows]]"
  - "[[adr/0599-adjacency-floor-arena]]"
  - "[[adr/0617-dense-slot-reservation-ladder]]"
---

# ADR-0908: A node's property vectors are charged for their real allocated capacity

## Context

A node's properties live in a compact record of two parallel vectors: key
ids (4 bytes each) and values (56 bytes each). The live-graph account
([ADR-0042](./0042-graph-memory-limit.md), amended by
[ADR-0202](./0202-graph-floor-memory.md)) prices them from the **length
alone**: the reserved length, the next power of two, times the element
size. The record refits both vectors to that reserved length after every
push, so for a record built by growth the charge and the allocation agree.
The memory module states the rule: a reservation and its charge are one policy.

Two things break the agreement.

- **Exact-size restore.** Checkpoint restore now sizes each node's vectors
  exactly, because a restored record is not grown by push. Its allocation is
  the length, not the next power of two. Charged as reserved, a 9-property
  node is billed 16 slots and holds 9: 420 bytes of phantom charge per node.
  The exact-size counterpart of the reserved charge already exists for
  sealed streams ([ADR-0599](./0599-adjacency-floor-arena.md)).
- **Copy-on-write drift (latent, exists today).** The record derives its
  clone, and a vector clone allocates capacity equal to length. The
  version chain clones the live record when a write spills or extends a
  chain, and overwriting an existing key does not refit. A cloned record
  can therefore hold a capacity different from its reserved length while
  the account says otherwise.

The census, the walk that proves the incremental counter, the incremental
charges (priced as before/after account of a node edit) and the admission
estimators all share the length-only model, so they are consistently wrong
for such records rather than inconsistent with each other.

## Decision

The charge for a node's property vectors follows the **real allocated
capacity**, in both vectors, everywhere a node is priced.

1. The compact record exposes one capacity-based heap figure: key capacity
   times 4 plus value capacity times 56. The node account, the census, the
   restore walk, the live-size oracle (`structure_bytes`) and the
   before/after incremental charges read that figure. The length-only
   property-vector term remains only inside the admission estimators
   (decision 4) and for relationship payloads, which this ADR does not
   touch.
2. **The invariant moves to the clone.** The record gets a hand-written
   clone that refits to the policy capacity (reserved length for grown
   records), so copy-on-write preserves capacity equal to policy. An exactly
   restored record keeps exact capacity until its first growth, at which
   point the existing refit moves it onto the reserved ladder. Capacity is
   thus authoritative for the charge, and policy is an invariant tested on
   clone, not an assumption.
3. **Restored stores are charged what they hold.** A store restored from a
   checkpoint is accounted at its real, smaller footprint, and admission and
   the memory ceiling ([ADR-0042](./0042-graph-memory-limit.md)) follow that
   figure. The ceiling is not held at the old over-charge for restored
   stores: headroom a restored store actually has is usable.
4. **Estimator choice: accept the bounded under-estimate, correct after
   apply.** The admission estimate for the first property added to an exactly
   restored vector of length n prices the growth as reserved(n+1) minus
   reserved(n), but the real reallocation goes from n to reserved(n+1). The
   estimate is short by (reserved(n) - n) slots at 60 bytes per slot:
   zero when n is a power of two, 420 bytes at n=9, below 60 bytes times n
   in general. The redo path carries no restored signal and none is added.
   The incremental charge after apply prices the node by real capacity, so
   the account is exact once the commit lands; only the pre-apply admission
   check is short, by an amount bounded per touched restored node. This is
   safe because the charge path never refuses (it adds with saturation) and
   the ceiling check is a pre-apply gate on estimates that already carry
   rounding slack elsewhere; the next admission sees the corrected account.
   The overshoot of a commit is bounded by the sum of that bound over the
   restored nodes it touches for the first time, and each such node leaves
   the exact state at that touch.

The growth policy of live vectors is unchanged: pushes still refit to the
next power of two.

## Alternatives considered

- **Charge as reserved; add a physical census field only.** The smallest
  change: the account stays length-only and a separate census field reads
  capacity. Gain: observability of the real footprint. Rejected as the
  end state because admission and the ceiling keep billing phantom bytes
  for restored stores, and the clone drift stays unmodelled. It ships first
  as the preceding step and this ADR builds on it.
- **A per-vector exactness flag in the record, charged by the exact or the
  reserved formula.** Keeps the model length-based and adds state to every
  record (a flag per node, 8 bytes with padding) that must be kept coherent
  across clone, restore and growth: parallel state that capacity already
  encodes. It also would not catch clone drift. Rejected.
- **Keep the model and document the restored-node over-charge.** No code.
  The over-charge is real for every restored node with a non-power-of-two
  property count, and it counts against the ceiling. Rejected: a restored
  store would be refused earlier than the same data built live.
- **Carry a restored/exact signal in the redo path to make the estimate
  exact.** Removes the bounded under-estimate. Costs a new field through
  redo encoding and every estimator site for a bound that is small and
  self-correcting. Rejected for now; revisit if a measured overshoot matters.

## Consequences

- Census node bytes and `structure_bytes` drop for restored stores, by up
  to 60 bytes times the gap between reserved length and length per node.
  Live-built stores are unchanged. Memory-shape baselines taken after a
  restore need a re-read, not a re-freeze, unless they restore.
- Admission and the ceiling relax for restored stores to the real figure.
  This is a contract-adjacent change to what a memory limit admits after a
  restore; the ceiling number itself is unchanged.
- No wire or API shape changes; only the values of existing byte figures
  move. A surface that exposes the account reports the lower number.
- One manual clone replaces a derive; the capacity-equals-policy invariant
  gets a direct test, closing the copy-on-write drift.
- The pre-apply estimate stays short on the first growth of an exact record,
  by the bound in the decision. Tests pin the bound at n=9 and at a power
  of two (zero).
- Slices, each small and separately mergeable: (1) the refit clone and the
  capacity-equals-policy invariant test; (2) the capacity-based figure read
  by the census, the restore walk and the oracle; (3) the incremental
  charges and the live node account read it, with the restored-store
  admission test; the estimator needs no slice unless the rejected exact
  signal is revisited.

## Later references

- The byte figures above (56 bytes per value, 60 per slot, 420 at n=9) were
  taken before [ADR-0904](./0904-value-boxes-temporal-and-point.md) shrank
  the value to 32 bytes; a slot is now `size_of::<u32>() + size_of::<Value>()`
  and the implementation and its tests read it from the types. The shapes
  of the decisions are unchanged.
- Decision 4's pre-apply gap did not materialize in the paths that reach a
  restored record: the first edit of a committed record spills a copy that
  is priced whole, and a later statement of the same transaction is priced as
  a spill too, so an in-place rewrite is only ever over-estimated. The tests
  pin that the estimate is never short and the counter exact once applied.
- [ADR-0929](./0929-exact-fit-node-property-vectors-at-build.md) sizes a
  node built from a property map exactly, as restore does; growth stays on
  the ladder.
