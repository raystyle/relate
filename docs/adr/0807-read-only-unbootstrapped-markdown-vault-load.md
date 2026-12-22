---
type: adr
area: engine
claim: dd7392d7600cbbf876faf4101f640da40733ebcf
date: 2026-12-07
deciders: Relate maintainers
name: 0807-read-only-unbootstrapped-markdown-vault-load
status: accepted
tags:
  - load
  - storage
  - wal
title: Read-only and ephemeral opens load unbootstrapped markdown vaults directly into memory with zero disk mutations
REFERENCES:
  - "[[adr/0137-wal-follow]]"
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0480-one-access-flag-read-only-freshness]]"
  - "[[adr/0500-store-target-and-load-source]]"
  - "[[adr/0623-engine-sidecar-dir-rename]]"
  - "[[adr/0649-vault-committed-ontology-file]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0738-ownership-marker-rename]]"
---

# ADR-0807: Read-only and ephemeral opens load unbootstrapped markdown vaults directly into memory with zero disk mutations

## Context

Markdown vaults ([ADR-0406](./0406-markdown-vault-snapshot-codec.md)) are directories of `.md` files with YAML frontmatter, optionally carrying a committed ontology (`ontology.yaml`/`ontology.json`, [ADR-0649](./0649-vault-committed-ontology-file.md)) and `relate.yaml` (`markdown.ontology`, [ADR-0719](./0719-store-committed-config-file.md)).

Previously, opening a never-bootstrapped markdown vault (no `.relate/` sidecar, no `.relate.lock`, no WAL) failed under `--read-only` ([ADR-0480](./0480-one-access-flag-read-only-freshness.md)) and `--load` ([ADR-0500](./0500-store-target-and-load-source.md)) for three reasons: native read-only opens unconditionally required `.relate.lock` and a WAL directory; unbootstrapped markdown vaults were not auto-detected without a sidecar or `--snapshot-format markdown`; and the markdown load path eagerly wrote `.relate/manifest.json` on bootstrap instead of deferring publication to writable opens. Read-only consumers — including queries over a version-controlled vault such as a repository's ADR corpus — had to copy the directory to scratch space and bootstrap it writable first.

## Decision

- **Zero-mutation read-only and ephemeral opens.** `OpenMode::ReadOnly` and `OpenMode::Ephemeral` (`--load`), together with `clone` and read-only `serve`, open a never-bootstrapped native markdown vault directly into memory with zero filesystem mutations: no `.relate/`, `.relate.lock`, `.relate.writer`, or WAL files are created.
- **Unbootstrapped detection rule.** Applies only on `OpenMode::ReadOnly` (with no explicit `wal_dir`) when the target directory exists, carries no engine or ownership markers (`.relate/`, `.cypherlite/`, `.relate.lock`, `.cypherlite.lock`, `.relate.writer`, `.cypherlite.writer`, `.reset-incomplete`), carries no classic snapshot-codec evidence, and satisfies one of:
  - `--snapshot-format markdown` (`SnapshotCodecKind::Markdown`) was explicitly requested (admitting even an empty directory); or
  - no codec was requested and the directory holds markdown vault evidence: at least one non-hidden, non-reserved `.md` file, or a vault-committed ontology (`ontology.yaml`, `ontology.json`, or `relate.yaml` declaring `markdown.ontology`).
- **Empty and non-markdown directories keep refusing.** Without explicit `--snapshot-format markdown`, an empty directory or a non-markdown directory still fails read-only open as a non-existent database.
- **Bootstrapped and legacy vaults keep their existing path.** Any vault carrying `.relate/`, `.relate.lock`, or legacy `.cypherlite/` / `.cypherlite.lock` / `.cypherlite.writer` takes the existing read-only path unchanged: uncheckpointed WAL replay, sidecar embeddings, dirty-WAL digest guard, and legacy adoption refusals ([ADR-0623](./0623-engine-sidecar-dir-rename.md), [ADR-0738](./0738-ownership-marker-rename.md)) stay intact.
- **Deferred bootstrap sidecar publication.** Writing `.relate/manifest.json` when `had_sidecar == false` is deferred through `DeferredOpenAction` rather than executed eagerly inside `load_with_checkpoint_lsn`: writable opens materialize the manifest in `finish_open`, while read-only and snapshot-only loads perform zero writes.
- **In-memory read-only WAL and follow/promote bounds.** Unbootstrapped read-only vaults attach an empty in-memory read-only WAL (no on-disk WAL, no writer lease). `OpenMode::Follow` (`--read-only=live`) is refused because there is no durable WAL to tail ([ADR-0137](./0137-wal-follow.md), [ADR-0480](./0480-one-access-flag-read-only-freshness.md)); `Database::promote` stays refused for non-follow read-only handles.
- **Structural safety invariants remain enforced.** Nested-under-database refusal (`reject_nested`), incomplete-reset refusal, symlink and FIFO refusal during the vault walk, mixed-codec refusal, and `relate.yaml` / committed-ontology validation all run unchanged.
- **Caller-supplied VFS parity.** Read-only `Database::open_vfs` with `SnapshotCodecKind::Markdown` on an unbootstrapped VFS (no sidecar and no WAL segments) follows the same zero-mutation in-memory WAL path.

## Alternatives considered

- **Require `--snapshot-format markdown` for unbootstrapped read-only vaults** — rejected: degrades ergonomics for `--load docs/` and `-d docs/ --read-only` on version-controlled vaults; `.md` and committed-ontology evidence is unambiguous once bootstrapped and classic markers are absent.
- **Always load via the sidecar-less path even when `.relate/` exists** — rejected: would silently ignore uncheckpointed WAL records, sidecar embeddings, stable IDs, and the [ADR-0623](./0623-engine-sidecar-dir-rename.md) / [ADR-0738](./0738-ownership-marker-rename.md) legacy guards.
- **Stage a temporary copy under `$TMPDIR` on read-only open** — rejected: wastes disk I/O and scratch space, violates the zero-mutation contract, and is unnecessary in a memory-first engine.
- **Support `--read-only=live` (`OpenMode::Follow`) via filesystem polling** — rejected: live freshness is WAL-tailing by design ([ADR-0137](./0137-wal-follow.md), [ADR-0480](./0480-one-access-flag-read-only-freshness.md)); an unbootstrapped vault has no WAL to tail.

## Consequences

- Version-controlled vaults (including this repository's `docs/` ADR vault) can be queried directly via `relate --load docs` or `relate -d docs --read-only` without copying or dirtying the working tree.
- `relate clone` and `relate serve --read-only` operate directly on unbootstrapped vaults with zero source mutation.
- Until a writable open bootstraps the vault, no stable-ID sidecar or cached embeddings exist; each unbootstrapped read-only open derives node and relationship IDs deterministically from path order and committed ontology or frontmatter inference.
- [ADR-0406](./0406-markdown-vault-snapshot-codec.md), [ADR-0480](./0480-one-access-flag-read-only-freshness.md), and [ADR-0500](./0500-store-target-and-load-source.md) gain Later references notes pointing to this decision.
