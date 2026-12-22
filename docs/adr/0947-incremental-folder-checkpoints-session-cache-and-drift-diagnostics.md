---
type: adr
area: engine
claim: b146b2435c7048276e162f3c5cf8226e704d3831
date: 2026-12-18
deciders: the maintainers
name: 0947-incremental-folder-checkpoints-session-cache-and-drift-diagnostics
status: accepted
tags:
  - checkpoint
  - errors
  - extensions
  - perf
  - storage
title: Incremental folder checkpoints, batched barriers, relate-codec/1 session cache, and drift diagnostics
REFERENCES:
  - "[[adr/0077-embedded-durability-boundary]]"
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0460-markdown-body-properties]]"
  - "[[adr/0834-folder-codec-extensions]]"
  - "[[adr/0837-folder-codec-commit-gate-and-ontology]]"
  - "[[adr/0863-folder-codec-file-selection-and-spec-mappings]]"
  - "[[adr/0877-markdown-is-the-built-in-folder-codec]]"
---

# ADR-0947: Incremental folder checkpoints, batched barriers, relate-codec/1 session cache, and drift diagnostics

## Context

Folder-backed stores — both the built-in markdown vault codec
([ADR-0406](./0406-markdown-vault-snapshot-codec.md),
[ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md)) and installed
`relate-codec/1` extensions such as the `structured` codec
([ADR-0834](./0834-folder-codec-extensions.md),
[ADR-0863](./0863-folder-codec-file-selection-and-spec-mappings.md)) —
scaled poorly on large stores and bulk exports for five compounding reasons:

1. **Serial per-file durability barriers.** Every staged and published file
   issued its own `create_dir_all`, `sync_all` (`F_FULLFSYNC` on macOS), and
   parent `sync_dir`. A 24,000-file export paid roughly 48,000 serial full
   disk barriers.
2. **Full-vault checkpoint reads and re-renders.** Every checkpoint walked
   the folder twice (guarded files, then views), read and CRC-hashed every
   untouched file, re-parsed the committed ontology, re-rendered every node
   file, and re-statted every file after apply — even on a 1-node mutation.
3. **Quadratic scanning and redundant parsing in `structured`.** Planning
   and rendering scanned unmodified CSV rows, located line numbers linearly,
   compiled mappings and decoded all files repeatedly across `check` and
   `encode`, and re-decoded the whole store during readback verification.
4. **Repeated full-file base64 IPC traffic.** `CodecBridge` serialized every
   selected file's bytes and the full committed ontology on every `check`
   and `encode` RPC even when unchanged across a live session.
5. **External-edit drift Catch-22.** When an external edit occurred while a
   database had uncheckpointed WAL writes, the guard reported only a bare
   boolean mismatch with advice to "close the database and reopen", which
   immediately hit the dirty-WAL guard on reopen without naming which files
   drifted or how to recover.

## Decision

### 1. Batched durability barriers for folder writes

`Vfs::atomic_write_batch` writes multiple files across up to 8 parallel
workers, deduplicating parent directory creation and `sync_dir`, and orders
staged/applied file writes using `durability_barrier()` (matching the WAL's
durability contract in [ADR-0077](./0077-embedded-durability-boundary.md)).
The two commit points — `.relate/checkpoint-journal/intent.json` and
`.relate/sidecar.json` — retain full `sync_all()` barriers so crash recovery
cannot observe a committed intent or manifest ahead of its staged or applied
payload.

### 2. Stat-first single-pass census, cached ontology, and incremental encode

- `VaultWalk::walked_both` collects sorted guarded paths (with `VfsMeta`)
  and view paths in one traversal. `stat_first_census` validates unchanged
  files by `(len, mtime)` with CRC fallback only when `mtime` is absent or
  changed, reading zero untouched files when metadata matches.
- `LoadedFolder` caches the parsed `CodecOntology` (valid while guarded
  store files remain unchanged) and tracks an explicit `EncodeBaseline`
  state (`FullRequired` vs `Incremental { vector_properties }`).
- `apply_journaled_delta` stages pre-images on demand only for deleted or
  overwritten paths, batches writes and removals, and refreshes `mtime` only
  for written guarded paths (`with_recorded_mtimes_for`).
- `FolderCodec::encode_incremental` is an optional trait hook (defaulting to
  `None` for full-encode fallback). The folder host computes dirty nodes from
  checkpoint dirty marks, pending commit-gate writes, relationship endpoints
  (including deleted relationships resolved from the prior sidecar), and
  rekey in-neighbors, reading only candidate existing files for live dirty
  nodes. Bootstrap, load re-baseline, legacy sidecars without store-file
  guards, and vector/body/schema changes fall back to full `encode`.
- `MarkdownCodec::encode_incremental` plans all node keys in memory, renders
  only dirty and rekey-affected nodes, updates embeddings incrementally, and
  emits views and patches byte-identical to full `encode`.

### 3. Linear-time `structured` encode, incremental readback, and bounded caches

`StructuredCodec` collapses all-`Keep` writes without re-scanning rows, uses
an `O(log N)` precomputed newline index for error locations, skips untouched
source files during rendering, shares one compiled `Model` across `check`,
runs ADR-0863 §8 readback verification incrementally over modified files
while preserving all five invariants, and keeps bounded mapping and
byte-capped LRU per-file decode caches.

### 4. Additive `relate-codec/1` session cache

`CodecInfo` gains an opt-in boolean `session_cache` (camelCase
`sessionCache`, default `false`, omitted on the wire when `false`). When a
child declares `sessionCache: true`:

- `relate_wire::codec::serve` enables a bounded 64 MiB LRU `SessionCache`
  keyed by canonical lowercase hex SHA-256 of raw file bytes and canonical
  sorted-key JSON of `CodecOntology`.
- `CodecBridge` tracks cached digests per live session, substituting
  `{ "path": ..., "sha256": ... }` (`WireFile::Cached`) and
  `ontologySha256` on subsequent calls.
- On child eviction, the child responds with JSON-RPC error `-32003`
  (`CODEC_CACHE_MISS`) without terminating the session; `CodecBridge` evicts
  the missing entries and retries the same call inline with full bytes and
  ontology once. A cache miss on an inline request fails closed.
- A child respawn resets the host's cache and enforces identical
  `sessionCache` capability in the handshake. Children not declaring
  `sessionCache: true` continue receiving full inline bytes and ontology.
- `StructuredCodec` opts in with `session_cache: true`.

### 5. Typed drift diagnostics and WAL-aware recovery guidance

External-edit guards compute a typed `DriftSummary` (bounded to 5 paths per
`added`, `modified`, `deleted` bucket plus `+N more` overflow). Refusal
messages include the summary while preserving existing pinned error
substrings. When uncheckpointed WAL writes exist, the runtime guard checks
WAL LSN read-only and reports both valid recovery paths — reverting external
edits or closing the database and removing `.relate/wal/` — instead of
directing users into the dirty-WAL reopen trap.

## Alternatives considered

- **Full-vault memory cache of file bytes in the host.** Keeps RAM
  proportional to vault size and still re-renders every node on markdown
  checkpoints; rejected in favor of stat-first census and
  `encode_incremental`.
- **Drop `sync_all` on journal intent and sidecar manifest.** Risks
  publishing a manifest pointing to unpersisted files after power loss;
  rejected to preserve [ADR-0077](./0077-embedded-durability-boundary.md)
  durability guarantees.
- **Unconditional `relate-codec/1` wire caching without capability opt-in.**
  Breaks existing external codec children that expect inline `bytes` and
  `ontology`; rejected in favor of opt-in `sessionCache: true`.
- **Auto-merging external edits with pending WAL writes.** Violates the
  fail-closed concurrent-writer boundary of
  [ADR-0406](./0406-markdown-vault-snapshot-codec.md) §5; rejected in favor
  of naming drifted paths and giving accurate recovery options.

## Consequences

- Single-node markdown checkpoints read zero untouched node files and skip
  re-reading the committed ontology while producing patches and views
  byte-identical to full encode.
- Bulk folder exports and `structured` edits avoid serial per-file
  `F_FULLFSYNC` stalls, quadratic CSV scanning, and repeated base64 IPC
  transfers.
- Existing `relate-codec/1` extensions remain wire-compatible with zero
  changes required.
- Drift refusals surface exact drifted paths and non-trapping recovery
  instructions without weakening fail-closed guards.
