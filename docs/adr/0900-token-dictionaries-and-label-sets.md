---
type: adr
area: engine
claim: 4450b0cbcd870db57dcb75b943bb184a22c64bea
date: 2026-12-11
deciders: Relate maintainers
name: 0900-token-dictionaries-and-label-sets
status: accepted
tags:
  - catalog
  - executor
  - perf
title: Per-kind token dictionaries with typed ids, and interned label sets
REFERENCES:
  - "[[adr/0033-compact-live-records-typed-csr]]"
  - "[[adr/0076-lock-free-interner]]"
  - "[[adr/0355-fxhash-core-maps-and-interned-domain-reads]]"
  - "[[adr/0541-resolve-tokens-to-ids-once-per-plan]]"
  - "[[adr/0589-label-set-counts-for-grouped-label-aggregates]]"
  - "[[adr/0687-plan-cache-token-footprint-invalidation]]"
---

# 0900: Per-kind token dictionaries with typed ids, and interned label sets

## Context

[ADR-0033](./0033-compact-live-records-typed-csr.md) interns node labels,
relationship types and property keys into one append-only `Interner`, and
[ADR-0076](./0076-lock-free-interner.md) made its id→string side a
`DashMap<u32, Arc<str>>`. The three kinds share one `u32` id space although
they differ in cardinality, hot paths and lifetime:

- A label id is numbered after every property key and relationship type
  interned before it, so it can be large. Labels cannot be packed into a small
  inline mask, and a label-set structure cannot index a table by label id.
- Every id→string read is a shard lookup (lock, hash) and an `Arc` clone, for
  vocabularies that are read-mostly and change only on first sight of a name.
- Nothing in the type system stops a property-key id being used as a label id:
  all three are bare `u32`.
- A per-kind memory account cannot be separated.

The planner IR already knows the kind by position (a pattern's label list, its
relationship-type list, an expression's property key), and the plan-cache
footprint ([ADR-0687](./0687-plan-cache-token-footprint-invalidation.md))
already keeps three separate id lists; only the id type is untyped
(`relate_names::TokenId(u32)`, [ADR-0541](./0541-resolve-tokens-to-ids-once-per-plan.md)).

Disk forms carry names, not ids (WAL, snapshot and Parquet round-trip strings;
the live store re-interns on restore), so a change of id numbering needs no
format change.

## Decision

1. **Three dictionaries**, one per kind (label, relationship type, property
   key). Each assigns ids dense from 0 in first-sight order and is append-only
   for the process lifetime.
2. **Typed ids**: `LabelId`, `RelTypeId`, `PropKeyId`, `#[repr(transparent)]`
   `u32` newtypes defined in `relate-names` (the leaf crate the planner IR
   already depends on). There is no conversion between kinds and no public
   `From<u32>`; an `.index()` accessor serves table indexing. The width is `u32` for all three kinds: a narrower id would add a hard per-store cap that data (a label per tenant, dynamic property keys) can reach, and saves no measurable bytes while node storage is a 4-byte set id and the structs holding a relationship-type id are padded to eight-byte alignment. The field is private to the newtype, so a kind may narrow later without touching a use site. Passing one kind
   where another is expected does not compile.
3. **Plan-time tokens are generic**: `Token<K>` (`Unresolved | Absent | Id(K)`)
   and `NamedToken<K>` replace the untyped `Token`/`TokenId`;
   `TokenResolver` resolves per kind. The kind is fixed by position, so no
   runtime tag is added.
4. **Lock-free id→string**: each dictionary stores its strings in an append-only
   segmented table (power-of-two segments published through `OnceLock`; a
   published entry never moves). A read is an index and a borrow: no lock, no
   hash, no `Arc` clone. In-house, no new dependency.
5. **string→id** stays one hash table per dictionary on the **seeded** hasher
   ([ADR-0355](./0355-fxhash-core-maps-and-interned-domain-reads.md)): names are
   client-chosen, so a keyless hash is barred. Only intern-on-first-sight
   writes; hot readers use plan-time resolution or the restore slice's name
   cache.
6. **Byte accounting is per dictionary**, summed into the store's existing
   logical-size account.

7. **Interned label sets.** A node's label list is a small set drawn from a tiny
   vocabulary, and the number of distinct sets is far smaller than the number
   of nodes. Each distinct sorted `LabelId` list is interned once into a
   `LabelSetId` (`u32`; the empty set is id 0) by hash-consing. The set table
   is append-only and segmented like the dictionaries: an id indexes the sorted
   `LabelId` slice, so a read is an index with no hash and no lock. The table
   holds ids only — no label strings. Its key hash uses the keyless id policy:
   its keys are engine-assigned ids a client cannot choose.
8. **A node stores its `LabelSetId`** (4 bytes) instead of a `Vec<LabelId>` (24
   bytes plus a heap allocation). `SET n:L` and `REMOVE n:L` resolve to the
   successor set through the table (a transition is a lookup, never a mutation
   of a stored list). Label membership of a node is a test against the set's
   sorted slice; a filter over many nodes may precompute a boolean per
   `LabelSetId` once per query.
9. **The engine holds no label text.** Executor operators, the set table and
   the live store work on `LabelId` / `LabelSetId` only; label strings exist
   only where a surface encodes a value for the wire or a binding, resolved
   from the dictionary at that point. The target shape of a node handed out of
   the engine is therefore a view over its interned set (a shared handle, a
   refcount per hand-out as today), not a per-node or per-set `Vec<String>`.
   The public `Node` type (`labels: Arc<Vec<String>>`) is read by every
   surface, so changing it is a public-API decision with its own ADR. Until
   that lands, the set table builds the current `Arc<Vec<String>>` lazily, once
   per set, on the first hand-out that needs it (a store whose results never
   return nodes never builds one), and both the stub and the full-node path
   take it from the table instead of building one per node.

Migration is one kind per change (labels first, because dense label ids are the
precondition for a label-set structure), each change deleting that kind from the
shared interner so no two id spaces coexist for the same kind.

## Alternatives considered

- **Inline bit-packed label ids in the node (as Neo4j does), spilling to a side
  record.** Rejected for now: it caps the label count or the labels per node,
  needs an overflow structure, and a membership test is a loop; the set table
  has no cap, gives integer set equality and shares the label strings, at the
  price of one table load per set read.
- **One label per node (as Kuzu does).** Rejected: the dialect is multi-label.
- **Keep a per-node `Vec<LabelId>` and a hash cache of the strings.** Rejected:
  it is today's structure — a heap allocation and a hashed cache lookup per
  node, and a full-node materialization that bypasses the cache.

- **Keep one id space, wrap in newtypes only.** Rejected: fixes mixing, not
  density, locks or accounting; labels stay sparse.
- **`lasso` / `string-interner` crates.** Rejected: a new dependency in an
  engine crate, and their resolve paths clone or borrow through structures that
  do not give a plain indexed borrow.
- **`ArcSwap<Vec<Box<str>>>`.** Rejected: copies the table on growth and adds an
  atomic load to every read; segments avoid both.
- **A static perfect hash for string→id.** Rejected: the vocabulary grows at
  runtime, and rebuild cost spikes mid-query for no gain on a path that is cold.
- **Runtime kind tag inside one `TokenId`.** Rejected: the kind is static at
  every use site; a tag spends bits and a check to recover what position says.

## Consequences

- A label id is a valid dense index, so tables keyed by label (per-label
  statistics, bitsets, membership masks, a label-set table) can be plain arrays.
- id→string is branch-light and lock-free for all three kinds.
- Ids of different kinds may be numerically equal; the type, not the number,
  distinguishes them. Code that keyed one map on a mixed `u32` must pick a kind.
- Plan-cache footprints, the planner IR and the restore name cache carry typed
  ids; the migration touches every site that read an id from the interner.
- A node's label storage is 4 bytes with no per-node allocation; label-set
  equality is an integer compare; until the public `Node` type changes, the
  stub and full-node paths share one lazily built string vector per distinct
  set, and no label text is held per node.
- Label-set interning is bounded by the number of distinct label combinations
  actually used; it is accounted in the store's logical size, and a store that
  churns through unbounded combinations pays that table's growth.
- Disk formats are unchanged.
- Per-store memory for tokens is unchanged in order of magnitude (distinct names
  are still stored once).

## Later references

- How a node leaves the engine — a set view in place of `Arc<Vec<String>>`, or
  no node object at all, with the final operator handing node references to a
  per-surface encoder that reads ids and resolves text only while writing — is
  decided by its own ADR across the surfaces that read `Node.labels`.
