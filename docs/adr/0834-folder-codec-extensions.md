---
type: adr
area: ecosystem
claim: 6da62d72b8f2565fe13867fbb69d7e4a1b7ea615
date: 2026-12-08
deciders: the maintainers
name: 0834-folder-codec-extensions
status: accepted
tags:
  - checkpoint
  - extensions
  - storage
title: The folder codec seam — a folder of files is a live writable store, read and written by one codec trait in process or behind relate-codec/1
REFERENCES:
  - "[[adr/0050-snapshot-codecs]]"
  - "[[adr/0103-engine-surfaces-testing-layout]]"
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0429-cli-extension-registry]]"
  - "[[adr/0447-extension-single-wire]]"
  - "[[adr/0623-engine-sidecar-dir-rename]]"
  - "[[adr/0837-folder-codec-commit-gate-and-ontology]]"
  - "[[adr/0863-folder-codec-file-selection-and-spec-mappings]]"
  - "[[adr/0877-markdown-is-the-built-in-folder-codec]]"
  - "[[adr/0896-a-store-names-its-folder-codec]]"
  - "[[adr/0947-incremental-folder-checkpoints-session-cache-and-drift-diagnostics]]"
---

# ADR-0834: The folder codec seam — a folder of files is a live writable store, read and written by one codec trait in process or behind relate-codec/1

## Context

The markdown vault codec
([ADR-0406](./0406-markdown-vault-snapshot-codec.md)) proved that a folder
of human-owned files can be the snapshot of a live store: the files load
into a graph, the WAL replays on top, and a checkpoint writes back only the
changed files — journaled, guarded against external edits, the engine's
state in the `.relate/` sidecar
([ADR-0623](./0623-engine-sidecar-dir-rename.md)). Other folders kept in
version control fit the same shape, but the engine may not link a parser per
format ([ADR-0103](./0103-engine-surfaces-testing-layout.md)). Installed
children already speak line-framed JSON-RPC
([ADR-0429](./0429-cli-extension-registry.md),
[ADR-0447](./0447-extension-single-wire.md)); a codec, though, is driven by
the host, and the markdown codec's safety must not be re-implemented per
codec.

## Decision

### 1. The seam

A folder codec is one trait, `FolderCodec`, defined with `CodecInfo`, the
exchange types, the typed error and the provider seam in the engine leaf
crate `relate-model` (exposed as `relate::folder_codec`). A codec selects
its files
([ADR-0863](./0863-folder-codec-file-selection-and-spec-mappings.md)),
decodes them into a keyed graph, checks commits
([ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md)) and encodes a
checkpoint into a patch. A refusal — `malformed` (a file it cannot read) or
`unsupported` (a state its files cannot express) — becomes the engine's
typed codec-refused error, its kind kept; a transport failure, a storage
error naming the codec and the step. Linking no engine, one implementation
runs in process or behind `relate-codec/1` (§5) unchanged. A store gets its
codec from the embedder or the process's provider
([ADR-0896](./0896-a-store-names-its-folder-codec.md)); markdown is built in
([ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md)). The engine
spawns no process and links no parser: it stays WASM-safe.

### 2. Codec identity

The snapshot codec vocabulary ([ADR-0050](./0050-snapshot-codecs.md)) gains
one internal kind, `folder`, for every codec but markdown. The sidecar
records the codec's name and version as one identity; a folder sidecar
missing either refuses the open, and a sidecar without a codec name is a
markdown vault. One name grammar (1 to 64 ASCII letters, digits, `.`, `_` or
`-`; no built-in codec's name but `markdown`) holds wherever a name is
recorded, declared, installed or supplied. A store reopens only with its
recorded codec, never falling back to another; a plain folder never
auto-detects — a requested format, a sidecar or a declared codec opens one.

### 3. The sidecar and the one host

A folder store keeps the markdown layout: the WAL under `.relate/wal/`, and
`.relate/manifest.json` with the envelope, the codec identity, the engine
state no file holds, every guarded file's stat, the key maps of §4, and the
codec's own state flattened beside the host's keys. One folder host serves
every folder store — walk, stat guards, dirty-WAL open guard, census,
journal, journaled apply, manifest and id restoration — over one guarded
class: the selected files, the store's own files
([ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md) §3), the views.

### 4. Keyed exchange; the host owns ids

`decode` answers nodes with a codec-chosen key (unique, stable across
reloads of unchanged files), labels and properties, and relationships
between keys. The sidecar maps nodes by key and relationships by (start key,
type, end key, ordinal — equal triples ranked by properties, then position),
so WAL replay lands on the same ids however a codec orders its output.
`encode` receives every node with its id and key (none if new) and every
relationship between ids; the patch names each new or changed key.
Properties travel as tagged value JSON; a value no codec can receive (a NaN)
fails the checkpoint before the call.

### 5. The wire: `relate-codec/1`

JSON-RPC 2.0 over the child's stdio, one message per line, the host the
client. `initialize` comes first, once — the protocol and the codec's
settings in, the protocol and `CodecInfo` out — then `select`, `decode`,
`encode`, `check`, and the optional `implicitKeys` and
`legacyRelIdentities`. A refusal is an error whose code names its kind
(`-32001`, `-32002`) and keeps the session; anything else is transport.
`CodecInfo` carries `name`, `version`, `fileExtensions`, and members absent
at their default: `wantsOntology`, `refusalPoint`, `walksHiddenFiles`,
`viewFileNames`, `checksLoadedGraph`; the codec state rides `decode` and
`encode` both ways. Every line goes through one encoder under a 256 MiB cap,
and an answer's value count is budgeted before it decodes.

### 6. The write contract: the codec computes, the host writes

A codec never touches the disk: `encode` returns the full new bytes of each
changed file and the paths to delete. The host skips byte-identical writes,
journals the old content of every file it overwrites or deletes, writes
atomically and publishes the sidecar last, so crash recovery and the
external-write guard are the host's.

### 7. Fail-closed rules

- A refusal, a protocol violation, or a child that exits or exceeds a cap
  aborts the open, commit or checkpoint before any file is touched.
- A patch path must be canonical and root-relative (no `..`, backslash,
  empty or `.` segment, `:`, hidden directory, control byte, or segment
  Windows aliases), not a store file, not excluded, and a selected file; a
  patch keying one node twice, or folding a write onto another file, fails
  the checkpoint.
- A duplicate key or dangling relationship fails the open; external edits
  fail closed as for a vault
  ([ADR-0406](./0406-markdown-vault-snapshot-codec.md) §5).

## Alternatives considered

- **Codecs in the engine, or `dlopen` plugins:** a parser per format, or
  unsafe loading. **MCP tools:** the MCP mount puts the child in control.
- **Codecs that see engine ids or write files:** ids break replay on
  reordered output; writing the disk skips the journal and the guards.

## Consequences

- A new format ships as an installed package with no engine change; a buggy
  codec can refuse a checkpoint but cannot corrupt a folder.
- A checkpoint pipes the selected files and the cut, so the line cap bounds
  a codec store's folder size.

## Later references

- [ADR-0947](./0947-incremental-folder-checkpoints-session-cache-and-drift-diagnostics.md)
  adds the optional `FolderCodec::encode_incremental` hook, batched
  durability barriers, on-demand delta journal staging, and the additive
  opt-in `sessionCache` capability on `relate-codec/1`.
