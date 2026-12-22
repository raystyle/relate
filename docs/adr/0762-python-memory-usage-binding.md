---
type: adr
area: surface
claim: 544aeccbf21a9cf5973b7e7dc97ceedfb649dbaf
date: 2026-12-03
deciders: Relate maintainers
name: 0762-python-memory-usage-binding
status: accepted
tags:
  - python
  - memory
  - observability
title: The Python binding exposes the logical memory charge as Connection.memory_usage()
REFERENCES:
  - "[[adr/0042-graph-memory-limit]]"
  - "[[adr/0706-vector-packed-coordinates]]"
---

# 0762: The Python binding exposes the logical memory charge

## Context

`Database::memory_usage` (ADR-0042) returns the logical size of the live
graph and indexes plus the configured cap. No binding exposes it, so a
Python caller can read only process RSS and cannot compare RSS with the
engine's own charge, for example to size vector stores (a vector payload is
a 16-byte header plus its packed bytes, ADR-0706).

## Decision

`relate.Connection.memory_usage()` returns `relate.MemoryUsage(used, limit)`,
a named tuple of `int` bytes and `Optional[int]` (`None` = unlimited). It is
the same pair `Database::memory_usage` returns: the graph-size meter, not the
statement-admission pool and not the expression-retention cap. A closed
connection raises `ProgrammingError`; a poisoned or fenced store raises
`OperationalError`. No new engine counter is added, and no other surface
changes in this decision; each further surface exposes the same pair through
its own ABI change.

## Consequences

- Benchmarks and callers can assert charge against RSS per store size.
- The meter's meaning is unchanged; documentation states it excludes
  allocator slack, transient load peaks and scan accelerators.
