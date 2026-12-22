---
type: adr
area: engine
claim: 79fc145ea36858599aaf8864554171b17a56aa5b
date: 2026-12-21
deciders: Relate maintainers
name: 0986-byte-arrays-are-range-indexed-by-their-bytes
status: accepted
tags:
  - values
  - index
title: Byte arrays are range-indexed by their bytes, equality seeks, and the key cap applies
REFERENCES:
  - "[[adr/0915-byte-array-properties]]"
  - "[[adr/0764-range-index-key-size-limit]]"
---
# ADR-0986: Byte arrays are range-indexed by their bytes, equality seeks, and the key cap applies

## Context

[ADR-0915](./0915-byte-array-properties.md) made a byte array a valid node and
relationship property. Its decision 5 left it out of every index: "a
byte-array value is not entered in a range or equality index in this slice",
a predicate over such a property to be answered by scan, with ordered access
a later slice.

The shipped behavior differs from that text. A byte array on a property under
a range index is entered in the index by its bytes, and the engine's
range-index key-size rule ([ADR-0764](./0764-range-index-key-size-limit.md))
prices it. Checked on the current tree:

- With `CREATE RANGE INDEX b_idx FOR (n:B) ON (n.b)` and twenty nodes holding
  distinct two-byte arrays, `PROFILE MATCH (n:B) WHERE n.b = $b RETURN n.b`
  plans a `NodeIndexSeek` ("RANGE INDEX n:B(b) WHERE b = $b") with one db hit
  and one row.
- `PROFILE MATCH (n:B) WHERE n.b > $b RETURN n.b` plans a `NodeByLabelScan`
  with a filter and reads all twenty nodes: an ordered comparison over bytes
  is answered by scan, correctly.
- The key a byte array occupies is the 2-byte array length, the number-type
  token and one byte per element: `3 + len` (`key_value_size`,
  `relate-executor/src/exec/index_key_validation.rs`). With the 8-byte entity
  id and the 1-byte type id the entry is `12 + len`, so 8163 bytes of content
  fit under the 8175-byte cap and 8164 do not, the boundary a live Neo4j
  2026.11 gives. The refused write names the index and the key size and
  writes nothing (`a_byte_array_respects_the_range_index_key_cap`,
  `relate/relate/tests/integration/bytes_value.rs`).

## Decision

1. **Indexed.** A byte-array property under a range index is entered in the
   index by its bytes, and an equality predicate over it is served by an
   index seek, as on Neo4j. An index created over a key that already holds
   byte arrays covers them.
2. **Key cap.** A byte array's index key counts toward the 8175-byte cap of
   [ADR-0764](./0764-range-index-key-size-limit.md): `3 + len` for the value
   slot, so 8163 bytes of content is the largest array a range index
   accepts. An over-cap write is refused with that ADR's error and writes
   nothing, at every boundary scope it covers.
3. **Ordered access stays a scan.** An ordered comparison (`<`, `<=`, `>`,
   `>=`) over a byte-array property is not served by an index range seek; it
   is answered by label scan and filter and returns the same rows. Admitting
   byte arrays to the ordered seek, byte-wise like a string, is a later
   decision made when a workload asks for it.
4. **Replaces decision 5 of ADR-0915.** Decision 5's statement that a
   byte-array value is not entered in a range or equality index no longer
   holds. Its other sentences stand: creating an index over a key that holds
   bytes is accepted, and a predicate the index does not serve is answered by
   scan and stays correct. Decisions 1-4 and 6 of ADR-0915 are unchanged.

## Alternatives considered

- **Keep decision 5 as written.** Rejected: it contradicts the shipped
  engine, whose index seeks and cap refusal are covered by tests, and it
  would leave the key-size rule describing a case the decision says cannot
  occur.
- **Decline byte arrays from the index and drop the cap case.** Rejected: an
  equality lookup on a byte-array key would become a scan, and a graph with
  such an index would accept writes Neo4j refuses, which breaks push.
- **Also admit byte arrays to the ordered range seek now.** Deferred: no
  workload asks for it, and it needs a byte-wise ordered key with its own
  plan-shape coverage.

## Consequences

- An equality lookup over an indexed byte-array key is a point read; a graph
  that stores content hashes or digests as bytes can index them.
- A byte array over 8163 bytes cannot be written under a range index, the
  same ceiling a string meets, so a larger blob belongs in an unindexed
  property.
- The planner and the surface docs need no change: the spec already states
  that a byte-array property is entered in range and equality indexes and
  counts toward the key-size cap.

## Later references

This ADR supersedes decision 5 of [ADR-0915](./0915-byte-array-properties.md)
only; ADR-0915 stays accepted for its other decisions.
