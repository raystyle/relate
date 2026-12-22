---
type: adr
area: engine
claim: ab8848f53e591153c24181786b15895e3321aa59
date: 2026-12-08
deciders: Relate maintainers
name: 0836-wasm-bundle-bytes
status: accepted
tags:
  - storage
  - wasm
title: "wasm32 opens and clones .rl bundle bytes — the bytes container on wasm, a VFS-destination clone, and the OPFS surface spelling"
REFERENCES:
  - "[[adr/0074-single-file-bundle-vfs]]"
  - "[[adr/0085-wasm32-build-split]]"
  - "[[adr/0105-optional-parquet-codec]]"
  - "[[adr/0136-read-only-open]]"
  - "[[adr/0145-wasm-opfs-vfs]]"
  - "[[adr/0161-exclusive-destination-creation]]"
  - "[[adr/0163-clone-to-snapshot-format]]"
  - "[[adr/0282-clone-covers-dir-bundle-matrix]]"
  - "[[adr/0835-open-and-clone-from-bundle-bytes]]"
---

# 0836: wasm32 opens and clones .rl bundle bytes — the bytes container on wasm, a VFS-destination clone, and the OPFS surface spelling

## Context

[ADR-0835](./0835-open-and-clone-from-bundle-bytes.md) gave the engine its
bytes grammars — `Database::open_bundle_bytes` and
`Database::clone_from_bytes` — over an in-memory bundle container, and
deferred wasm32: "wasm32 keeps neither method until a wasm bundle-VFS
decision exists." The wasm surface ([ADR-0145](./0145-wasm-opfs-vfs.md)) is
the surface that motivated the bytes work in the first place: a page that
`fetch()`es a `.rl` bundle has no entry point today — `RelateDb.open` takes
only `opfs://name`, and the engine's `.rl` open was file-backed.

## Decision

1. **The bytes container compiles on wasm32; the host file does not.**
   The bundle container's backing keeps one implementation with two
   variants — `BundleIo::Host(File)` compiles only off wasm32 (cfg-gated
   variant and arms), `BundleIo::Bytes(Box<[u8]>)` compiles on every
   target. Superblock selection, catalog validation, ownership checks, and
   WAL-tail validation are byte-identical code on both targets; only the
   host-admission half (locking, create-exclusive, peek) stays native.
   `Database::open_bundle_bytes` and its read-only construction are
   ungated: the ephemeral grammar needs no filesystem, so wasm32 gets it
   as-is.

2. **The durable grammar on wasm is a caller-supplied VFS destination.**
   `Database::clone_from_bytes_into_vfs(bytes, dest, opts)` is the
   clone-from-bytes grammar with the destination a `Vfs` the caller
   prepared (wasm's OPFS slot pool) instead of a host path: the source
   opens as the URI grammar's frozen source, the destination codec and
   committed-file carry follow `Database::clone`'s contract exactly
   ([ADR-0163](./0163-clone-to-snapshot-format.md)), and the
   create-exclusive contract ([ADR-0161](./0161-exclusive-destination-creation.md))
   is spelled for a pool: the destination VFS must be **empty** — the
   `CreateExclusive` arm of the VFS store construction itself refuses a
   non-empty pool with the typed `Error::DestinationExists` this
   decision introduces (the successor ADR-0161's rejected
   dedicated-variant alternative needed, its Display byte-identical to
   the historical `Storage` rendering and the `DESTINATION_EXISTS`
   prefix constant retired), so the mode and the check are one fact —
   and a failure after the publish started, or after the clone's own
   open failed, empties the VFS back
   before the error returns. The method takes the destination store's
   own open request and returns the opened clone, because a `Vfs` open
   resolves its codec from the request rather than the store: the
   engine opens the store in the codec it published, and no surface
   spells the destination-cleanup discipline. The method compiles on
   every target (a non-wasm caller may
   pass any VFS); `clone_from_bytes` keeps its URI-destination,
   native-only shape.

3. **The wasm surface spells the two grammars `openBundle` and
   `cloneBundle`.** Per ADR-0835 §5's per-surface naming, the
   bytes-receiving opens become input kinds of the verbs the surface
   already has: `RelateDb.openBundle(bytes, preview?, options?)` is the
   ephemeral grammar — a read-only handle, writes refused exactly like a
   read-only open, the bytes released once loaded — and
   `await RelateDb.cloneBundle(bytes, "opfs://<name>", preview?,
   options?)` is the durable one: it clones the bytes into a freshly
   prepared OPFS pool and returns the writable handle. The host owns the
   `fetch()`; the engine has no network stack and gains none.

4. **The wasm32 codec floor is the decode constraint.** A wasm32 build
   decodes JSON and Markdown bundles ([ADR-0105](./0105-optional-parquet-codec.md)
   keeps Parquet off the target); a Parquet bundle refuses with the typed
   codec-unavailable error at the open, before anything is created. A
   clone keeps the source's codec — on wasm32 that codec is always one
   the build can write — so the surface exposes no transcode override;
   the engine method carries `CloneOptions` unchanged for callers that
   want one.

## Alternatives considered

- **Stage the bytes into an OPFS file and open the path.** Rejected for
  the same reason ADR-0835 rejected the temp file: doubles the I/O,
  leaves residue, and the wasm surface has no path open to stage into.
- **A wasm-side container parser in `relate-wasm`.** Rejected: re-splits
  the one container fact — the crate would drift from the engine's
  validation; the bytes backing is the same code compiled for the
  target.
- **`clone_from_bytes` with an `opfs://` destination URI.** Rejected:
  the URI destination arms are host-path machinery (leases, canonical
  paths, `std::fs` cleanup); a VFS destination is a different half, and
  spelling it as a URI would fake a filesystem wasm32 does not have.
- **A transcode option on the wasm surface.** Rejected (decision 4): the
  source must decode on wasm32 regardless, so the kept codec is always
  writable there; the override would be dead surface.

## Consequences

- wasm32 gains `Database::open_bundle_bytes` and the new
  `clone_from_bytes_into_vfs`; the `wasm` CI stage's
  `cargo check --target wasm32-unknown-unknown` on `relate-storage` and
  `relate-wasm` gates the cfg surgery.
- `BundleIo::Host` and the host-admission constructors
  (`open_or_create`, `open_create_exclusive`, `open_read_only`,
  `open_peek`, `lock_host`) are native-only behind cfg; the bytes
  constructors (`open_read_only_bytes`, `open_peeked_read_only`) and the
  container logic compile everywhere. `BundleVfs` stays a public type on
  both targets; on wasm32 it has no public constructor — bytes opens go
  through `relate_storage::bundle_bytes_vfs`.
- ADR-0835's wasm deferral is decided: its Later-references note names
  this ADR.
- The OPFS clone's emptiness pre-check is the pool's whole namespace:
  an OPFS name prepared for a clone must be fresh. A host that wants to
  re-materialize wipes the name first (`RelateDb` reset semantics).
