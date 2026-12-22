---
type: adr
area: engine
claim: 06616e3149b95c18670bd428bf928b43e1e1c56c
name: 0786-vector-matrix-deleted
status: accepted
tags:
  - perf
  - search
  - values
title: Delete the packed f32 vector matrix — NONE and SCALAR indexes use the exact Value scan
REFERENCES:
  - "[[adr/0256-vector-search-flat-scan-rewrite]]"
  - "[[adr/0424-vector-binary-companion]]"
  - "[[adr/0705-vector-search-packed-matrix]]"
  - "[[adr/0706-vector-packed-coordinates]]"
  - "[[adr/0780-companion-default-on]]"
---

# 0786: Delete the packed f32 vector matrix — NONE and SCALAR indexes use the exact Value scan

## Context

[ADR-0705](./0705-vector-search-packed-matrix.md) added a lazily built,
incrementally refreshed packed `f32` matrix per `(label, property)` so an
exact vector SEARCH walked contiguous rows instead of resolving every
candidate's property map and `Value` list. [ADR-0424](./0424-vector-binary-companion.md)
decision 5 set its fate: after the slice-kernel step, measure the matrix on
against off, and delete it if its advantage is about 1.1x or less.
[ADR-0706](./0706-vector-packed-coordinates.md) packed the stored coordinates
and left the matrix outside that change.
[ADR-0780](./0780-companion-default-on.md) turned the RaBitQ binary companion
on by default for a BINARY-quantized index (every index's DDL default), so a
default search no longer reaches the matrix at all.

A same-VM measurement of a NONE-quantized index — the exact `Value` scan with
ADR-0706's `as_f32` slice kernels against the packed matrix — put the matrix
at 1.38x p50 at 100,000 x 1024 and 1.45x at 1,000,000 x 1024. The edge is
real but narrow, and it is paid in resident memory: the matrix holds a second
four-byte copy of every coordinate, +404 MiB RSS at 100,000 x 1024 and
+3,968 MiB at 1,000,000 x 1024, after a first-search build that took 6.9 s at
1,000,000 x 1024. It also serves only an exact, committed, single-label node
view: a relationship or multi-label index, an older pinned snapshot and a view
with an uncommitted write all scan `Value`s.

The default BINARY index never uses it (ADR-0780), the repository is private
with no users, and `NONE`/`SCALAR` are admission shapes rather than measured
workloads. Keeping a second full copy for a sub-1.5x exact-scan edge is no
longer the trade.

## Decision

1. **Delete the matrix and what exists only for it.** `graph/vector_matrix.rs`
   (the slot registry, the lazy build and incremental refresh, the
   `with_vector_matrix` serve path and the `take_vector_matrix_serves` test
   seam), the matrix branch in `exec/vector.rs` (`matrix_window`), the `matrix`
   field of `VectorScanCounters` / `PlanVectorScanWire`, the `VectorScanMatrix`
   wire key and the `matrix` key in the `relate.plan/v1` vector-scan group, and
   the matrix differential suite.
2. **NONE and SCALAR take the exact `Value` scan.** A `NONE`- or
   `SCALAR`-quantized index, and a BINARY index the companion declines, run
   `exec::vector::value_window` over the stored coordinates; an `f32`-family
   `VECTOR` value (and a packed property) runs the `as_f32` slice kernels of
   [ADR-0706](./0706-vector-packed-coordinates.md). The answers are the
   ADR-0256 scores bit for bit.
3. **The companion is untouched.** Its build, its dirty tracking
   (`DirtyWrites`, now used only by it), its exact rerank and its default-on
   behavior stay ([ADR-0424](./0424-vector-binary-companion.md),
   [ADR-0780](./0780-companion-default-on.md)). `RELATE_VECTOR_COMPANION=off`
   now selects the exact `Value` scan for every index.
4. **The plan group names the two remaining paths.** PROFILE and the
   `relate.plan/v1` document report `{value_scan, companion}`; the wire emits
   `VectorScanValue` and `VectorScanCompanion` together on an operator that ran
   a scan. The `matrix` key is removed, not kept at zero: no consumer reads it,
   and the group's presence rule already names only the paths that exist.
5. **No new rung and no replacement cache.** The companion is the cheap first
   stage; this change is a deletion, not a substitution.

## Alternatives considered

- **Keep the matrix at its 1.38x-1.45x edge.** Rejected: it is a second full
  copy of the vectors (+404 MiB at 100,000 x 1024, +3,968 MiB at 1,000,000 x
  1024) that the default BINARY index never uses, while the exact scan is
  within about 1.4x.
- **Keep the `matrix` key at 0 for wire compatibility.** Rejected: the plan
  document is versioned and no in-repo or client consumer needs a dead key. The
  benchmark harness folds a missing count to zero, and only its matrix-on arm
  needs retargeting to the exact scan.
- **Keep the matrix for NONE/SCALAR only.** Rejected: the same resident cost
  for the shapes users do not run by default; the exact `Value` scan serves
  them.
- **Rebuild the matrix compressed or memory-mapped.** Out of scope: the
  companion already provides a cheap first stage, and a new cache would need
  its own ADR.

## Consequences

- A `NONE`/`SCALAR` (or declined BINARY) search takes the exact `Value` scan.
  Same-VM warm p50, before (`origin/main`) against after, 384-dimension NONE
  index: 10,000 rows 1.56 ms to 2.09 ms (1.34x) and 100,000 rows 11.3 ms to
  15.6 ms (1.38x, from the least-loaded interleaved pairs; the shared box
  carried load 7-35, so the ratio comes from adjacent pairs, not absolute
  times). The two binaries were verified by SHA-256 and the PROFILE path
  marker.
- Resident memory drops by the matrix's second copy; the companion's few
  percent of an `f32` row remains the only vector-scan cache.
- PROFILE loses the matrix count. The Rust, Python, C, Java, CLI, Bolt and HTTP
  specs and the client skill references now describe `{value_scan, companion}`.
- The private benchmark suite must retarget its matrix-on arm to the exact
  scan and tolerate a missing `matrix` key (its `vector_scan_counts` already
  maps an absent key to 0; `check_path`'s matrix arm is the one assertion that
  needs the change).

## Verification

- Unit: the `Value` scan's slice kernels and the companion unit suites pass;
  the plan wire decodes the two-key group and rejects a half-present group.
- Integration: a `NONE` index reports `value_scan` and returns the
  hand-computed exact ranking; `NONE`, `SCALAR` and `BINARY` land on the same
  SEARCH operator with their serving path; the companion differential walk
  still compares every answer to the exact `Value` scan; the syntactic
  perturbations of one search report one path.
- Measurement: a same-VM A/B, before (`origin/main`) against after, over a
  NONE-quantized 384-dimension index at 10,000 and 100,000 rows, warm p50; the
  two binaries were verified by SHA-256 and the PROFILE path marker (before:
  `VectorScanMatrix`, after: `VectorScanValue`).
