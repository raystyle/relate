---
type: adr
area: engine
claim: b0fba72e21c39a117f73cb79d55b07c476a6eecc
date: 2026-12-16
deciders: the maintainers
name: 0935-export-bundle-bytes
status: accepted
tags:
  - storage
  - wasm
title: Export a store as .rl bundle bytes — a writable in-memory bundle destination behind the one publish path
REFERENCES:
  - "[[adr/0085-wasm32-build-split]]"
  - "[[adr/0105-optional-parquet-codec]]"
  - "[[adr/0136-read-only-open]]"
  - "[[adr/0161-exclusive-destination-creation]]"
  - "[[adr/0163-clone-to-snapshot-format]]"
  - "[[adr/0460-markdown-body-properties]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0834-folder-codec-extensions]]"
  - "[[adr/0835-open-and-clone-from-bundle-bytes]]"
  - "[[adr/0836-wasm-bundle-bytes]]"
  - "[[adr/0877-markdown-is-the-built-in-folder-codec]]"
  - "[[adr/0896-a-store-names-its-folder-codec]]"
---

# ADR-0935: Export a store as .rl bundle bytes — a writable in-memory bundle destination behind the one publish path

## Context

[ADR-0835](./0835-open-and-clone-from-bundle-bytes.md) and
[ADR-0836](./0836-wasm-bundle-bytes.md) shipped the bytes-to-store direction:
a `.rl` bundle's bytes open and clone into a store. The reverse is missing —
a store becomes a `.rl` bundle only by writing the container to a host file,
so a wasm page holding a store (OPFS or the ephemeral bytes view) cannot hand
it back to the host as a file: no download, upload, or save.

The gap is one backing. `BundleIo` is `Host(File) | Bytes(Box<[u8>])`, and the
bytes arm refuses every mutation (`vfs/bundle/io.rs`), while every writable
constructor needs a host `File` (`bundle/host.rs`) — native-only. Above it the
container code is target-neutral: below `BundleVfs` the writer reaches the
backing only through the `BundleIo` primitives (`set_len` for page allocation
and the empty WAL, `write_all_at` for pages), so one writable in-memory
backing is the whole gap.

## Decision

1. **One engine method: `Database::export_bundle`.** It returns the store's
   `.rl` container image as its exact bytes. The cut is the one `clone` takes:
   the same `publish_cut` (`publish.rs`), driven into a fresh in-memory
   `BundleVfs` built exactly as `publish_into_vfs` builds a VFS destination
   (`StoreTarget::from_vfs_with_codec_opening` under `CreateExclusive`), then
   read back out through a `BundleVfs` byte-extraction accessor. The
   destination codec is the one `clone` resolves — the source store's own
   (`resolve_dest_publish`, [ADR-0163](./0163-clone-to-snapshot-format.md)),
   with the markdown body-property inheritance a clone applies
   (`clone_codec_config`, [ADR-0460](./0460-markdown-body-properties.md)) — so
   export is the clone's publish into a `BundleVfs`, never a transcode and
   never a second spelling of the codec decision. There is no second encoder.
   The method compiles on every target and mutates nothing.

2. **The bundle backing gains one writable in-memory variant.** `BundleIo`
   grows `Mem(Vec<u8>)`: writable yields `Ok`, `set_len` resizes,
   `write_all_at` zero-fills the gap then writes (a host file's sparse write),
   `read_exact_at` and `durability_barrier` behave as the bytes arm's. The
   `Bytes` arm stays read-only by construction
   ([ADR-0835](./0835-open-and-clone-from-bundle-bytes.md) §3): an input
   handle and an exported image never alias a writable backing.

3. **The cut, per case.** `publish_cut` takes its cut under one publication
   read guard, reading the WAL LSN and the graph's `commit_ts` under it
   (`publish.rs:232-234`), while every applied commit holds the exclusive side
   of the same lock (`shared.rs:143-144, 181-185`) — the readings cannot skew.
   **Commits after the last checkpoint are included**: the checkpoint dumps
   the live graph at `snapshot_ts`, not the last on-disk snapshot
   (`checkpoint.rs:59-76`), and the destination WAL is initialized empty at
   that LSN (`publish.rs:261`) — the image carries no WAL tail and its next
   commit would be LSN + 1. **An open explicit transaction is excluded and
   does not refuse**: `begin` stages every write in the transaction's
   `WriteScratch` (`txn.rs:369-395`) until commit (`txn/commit.rs:134-174`),
   so the export is the last committed state, the fact the wasm surface
   already states for reset and rollback (`bindings.rs:261-264`). **A
   concurrent writer is excluded from the cut**: its commit either completed
   before the guard or waits behind it for the whole publish, pinned by
   `clone_beside_a_writer_is_a_frozen_cut`
   (`relate/relate/tests/integration/clone.rs`). Refusals: the guard fails on
   a poisoned or unhealthy store (`shared.rs:559-563`), the carried config
   must read and parse (`CarriedConfig::read`, ADR-0719) — an invalid
   committed config refuses instead of exporting a bundle under a different
   contract — and a markdown source's recorded body-property configuration
   must read (`recorded_body_properties`, the clone's own inheritance rule,
   ADR-0460). The source's open mode and a memory store never refuse, because
   the cut reads the live graph rather than a store file.

4. **wasm spells it `RelateDb.exportBundle()`.** It returns the handle's
   bundle bytes as a `Uint8Array`, for any live handle — in-memory,
   OPFS-backed or the ephemeral `openBundle` view — because export reads and
   never writes. A handle parked by a failed reset refuses with the shared
   read-only refusal: it can see only the throwaway read-only sink, never a
   store the caller opened, so it hands back no bytes. The
   image carries the source store's own codec, the one `clone` keeps
   ([ADR-0163](./0163-clone-to-snapshot-format.md)): a store whose committed
   `relate.yaml` names a folder codec (`folder.codec: markdown`,
   [ADR-0896](./0896-a-store-names-its-folder-codec.md)) exports a markdown
   image whose config and checkpoint name the same codec, where a build
   default would plant a config the checkpoint contradicts. Every codec a
   handle can hold is compiled into the exporting build and decodes on it, so
   the exporting build's `openBundle` reads what it exports — on wasm32 the
   codecs are JSON and Markdown
   ([ADR-0105](./0105-optional-parquet-codec.md),
   [ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md)). A store
   opened through a provider-resolved folder codec
   ([ADR-0834](./0834-folder-codec-extensions.md),
   [ADR-0896](./0896-a-store-names-its-folder-codec.md)) refuses the export:
   a `.rl` publish cannot encode that codec, exactly as a clone into a folder
   destination refuses, and the refusal is better than an image whose carried
   config names a codec its checkpoint does not hold.

## Alternatives considered

- **Make the existing `BundleIo::Bytes` arm writable.** Rejected: that arm is
  the read-only-by-construction backing `openBundle` rests on
  ([ADR-0835](./0835-open-and-clone-from-bundle-bytes.md) §3); a separate
  writable variant keeps the promise intact.
- **Publish into the OPFS pool and read the files back.** Rejected: OPFS is a
  slot pool with its own catalog, not the single-file container, and the bytes
  handle has no filesystem at all — the result would not be a `.rl` bundle.
- **A second container encoder over a `MemoryVfs` tree (the parallel
  encoder).** Rejected: it would duplicate the page allocation and catalog
  logic that exist once in the container code, and two writers of one format
  drift; the one publish path already turns any source into a bundle.
- **Export the last on-disk checkpoint instead of the live cut.** Rejected: it
  would silently drop WAL-applied commits, and a store that never checkpointed
  would export empty.
- **A transcode override on the wasm export.** Rejected: the export is the
  clone's publish, and the clone keeps the source's codec
  ([ADR-0163](./0163-clone-to-snapshot-format.md)); a caller needing another
  codec clones to a `.rl` path with `--to-snapshot-format`.

## Consequences

- The engine gains `Database::export_bundle` and the `Mem` backing; the
  existing bytes read paths and the clone grammars are unchanged.
- wasm32 gains `exportBundle`; the per-PR `cargo check -p relate-wasm --target
  wasm32-unknown-unknown` gate covers the new arms' cfg shape.
- An exported image opens with `openBundle`, `cloneBundle`, or a native
  `Database::open` of a written file — the same container `clone` writes, at
  the source store's own codec exactly as `clone` writes it.
