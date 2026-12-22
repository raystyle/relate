---
type: adr
area: engine
claim: c45258199371a363e2a267dab21b84e4b3b7b98d
date: 2026-12-08
deciders: Relate maintainers
name: 0835-open-and-clone-from-bundle-bytes
status: accepted
tags:
  - storage
  - load
title: Open and clone a store from .rl bundle bytes — an in-memory bundle source behind two engine grammars
REFERENCES:
  - "[[adr/0072-virtual-filesystem]]"
  - "[[adr/0074-single-file-bundle-vfs]]"
  - "[[adr/0136-read-only-open]]"
  - "[[adr/0156-directory-clone]]"
  - "[[adr/0161-exclusive-destination-creation]]"
  - "[[adr/0163-clone-to-snapshot-format]]"
  - "[[adr/0282-clone-covers-dir-bundle-matrix]]"
  - "[[adr/0500-store-target-and-load-source]]"
  - "[[adr/0719-store-committed-config-file]]"
---

# 0835: Open and clone a store from .rl bundle bytes — an in-memory bundle source behind two engine grammars

## Context

A `.rl` single-file bundle ([ADR-0074](./0074-single-file-bundle-vfs.md)) is
the portable form of a store, and the form that moves over the wire: a
downloaded artifact, an attachment, an HTTP or MCP response body. Today
those bytes reach the engine only through a host file — write them
somewhere, then open the path — so every consumer of a downloaded bundle
pays a filesystem round-trip and a temp-file lifecycle it did not want, and
the bytes' untrusted provenance is handled nowhere in one place.

The engine already has both halves of a better answer: `Database::open`
opens a `.rl` path read-only through the frozen [ADR-0136](./0136-read-only-open.md)
path, and `Database::clone` ([ADR-0282](./0282-clone-covers-dir-bundle-matrix.md))
publishes a read-only source into a new store. What is missing is the
in-memory source: the bundle container ([ADR-0074](./0074-single-file-bundle-vfs.md))
is file-backed — its pages, catalog, and locking all live on a `File`
handle.

## Decision

1. **Two engine grammars over one in-memory source.**
   `Database::open_bundle_bytes(bytes, opts)` is the ephemeral grammar: the
   bytes load into a read-only view — snapshot loaded, in-bundle WAL
   replayed, source released once the load completes (the
   [ADR-0500](./0500-store-target-and-load-source.md) ephemeral shape).
   `Database::clone_from_bytes(bytes, dest, opts)` is the durable-target
   grammar: the same in-memory source opened as `clone`'s frozen source and
   published by `clone`'s existing machinery — exclusive destination
   ([ADR-0161](./0161-exclusive-destination-creation.md)), kept or
   transcoded codec ([ADR-0163](./0163-clone-to-snapshot-format.md)),
   failure cleanup. The two are entry points, not flags: no path-taking
   API grows a bytes mode.

2. **Bytes are the `.rl` host file minus the host.** The container backing
   generalizes to `BundleIo::Host(File) | Bytes(Box<[u8]>)` — **one**
   container implementation. Superblock CRC selection, catalog bounds,
   page-ownership checks, WAL tail validation, codec-evidence resolution,
   and committed-config validation are byte-identical between a `.rl` path
   open and a bytes open; a bytes open holds no lock and touches no file.
   `wal_dir` refuses exactly as a `.rl` source's does — a bundle embeds its
   WAL.

3. **Read-only by construction.** The bytes form of the VFS refuses every
   mutating operation with one typed error, and the engine open is the
   ephemeral mode: writes and checkpoints refuse exactly like
   `OpenMode::ReadOnly`, `opts.mode` is not consulted (the documented
   ignored-field precedent `Database::open_vfs` sets for `wal_dir`), and
   every other `OpenOptions` knob applies. A writable store comes only
   from the clone grammar.

4. **The downloaded-file trust posture.** Bundle bytes are untrusted input,
   treated exactly as a host file's bytes are: every validation that guards
   the path form guards the bytes form, and a malformed container is a
   typed error, never an empty database. The bytes never receive a host
   path, so nothing can be written back to them;
   `clone_from_bytes` re-validates the committed config it carries
   ([ADR-0719](./0719-store-committed-config-file.md)) before the
   destination is created, and a refused source never creates one.

5. **Per-surface naming.** The Rust primitive names the grammars; every
   other surface derives its spelling from the verbs it already has — a
   bytes-receiving open or clone becomes an input kind of the existing
   verb, not a new command. Neither method compiles on wasm32, which has
   no bundle VFS; a wasm bytes form is a future decision.

## Alternatives considered

- **Stage the bytes through a temp file and open the path.** Rejected:
  touches the filesystem the bytes form exists to avoid, doubles the I/O,
  leaves temp residue to clean up, and grants the untrusted bytes a host
  path the trust posture says they never get.
- **A second, in-memory-only container parser.** Rejected: re-splits the
  one container fact — two parsers would drift; the backing enum keeps one
  implementation behind both.
- **A bytes mode or flag on the path-taking APIs.** Rejected: a mode field
  is either silently overridden or grows a refusal matrix per endpoint;
  the bytes open is read-only by construction and the doc says the field
  is not consulted.
- **Writable-in-place on the bytes.** Rejected: the bytes are the caller's
  buffer — writing them back would mutate the caller's memory or silently
  copy; the clone grammar is the writable story.
- **Taking ownership (`Vec<u8>` / `Box<[u8]>`) instead of `&[u8]`.**
  Rejected: `&[u8]` accepts every caller shape (a slice of a larger
  buffer, mmap'd bytes, a language client's memory) and the one copy it
  costs is transient against the load's own footprint.

## Consequences

- Every surface that receives a downloaded `.rl` — HTTP, MCP, CLI, the
  language clients — builds on these two primitives: `open_bundle_bytes`
  for a read-only view, `clone_from_bytes` for a durable store.
- The [ADR-0074](./0074-single-file-bundle-vfs.md) container format is
  unchanged: a bundle opened from bytes and the same bundle opened from its
  host file are the same input.
- `BundleVfs::path()` is removed — it had no callers, and the backing
  variant (`BundleIo`) is the one host-vs-bytes discriminator; the bytes
  form has no host file to name.
- `BundleFile::set_len` refuses through the bundle's writability gate
  before touching the backing — the bytes form's typed refusal. A
  read-only host open keeps its pre-existing shape: the gate passes (a
  host backing is writable or not by its fd, not by construction), and
  the read-only descriptor's OS-level refusal answers.
- wasm32 keeps neither method until a wasm bundle-VFS decision exists.

## Later references

[ADR-0836](./0836-wasm-bundle-bytes.md) is that decision: the bytes
backing of the container compiles on wasm32 (the host file stays
native-only), `Database::open_bundle_bytes` is ungated, and the durable
grammar gains a caller-supplied-VFS destination
(`clone_from_bytes_into_vfs`) for the wasm surface's OPFS pool. This
ADR's two grammars and its container contract are unchanged — the bytes
form is the same code compiled for the target.
