---
type: adr
area: engine
claim: e6681332b01e821712265c650ff512d81a7bc9d5
date: 2026-12-10
deciders: the maintainers
name: 0877-markdown-is-the-built-in-folder-codec
status: accepted
tags:
  - checkpoint
  - extensions
  - storage
title: Markdown is the built-in folder codec, in its own crate, served by the one folder host
REFERENCES:
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0460-markdown-body-properties]]"
  - "[[adr/0623-engine-sidecar-dir-rename]]"
  - "[[adr/0804-markdown-exclude-vault-walk]]"
  - "[[adr/0807-read-only-unbootstrapped-markdown-vault-load]]"
  - "[[adr/0834-folder-codec-extensions]]"
  - "[[adr/0837-folder-codec-commit-gate-and-ontology]]"
  - "[[adr/0863-folder-codec-file-selection-and-spec-mappings]]"
  - "[[adr/0947-incremental-folder-checkpoints-session-cache-and-drift-diagnostics]]"
---

# ADR-0877: Markdown is the built-in folder codec, in its own crate, served by the one folder host

## Context

The markdown vault codec ([ADR-0406](./0406-markdown-vault-snapshot-codec.md))
and the folder codec host ([ADR-0834](./0834-folder-codec-extensions.md))
both keep a store as a folder of files beside a `.relate/` sidecar. Two
implementations of that machinery — two loads, two checkpoints, two id
restorations, two dirty-WAL paths — mean every fix lands twice.

The markdown codec is a format: it reads `.md` files into a keyed graph
and renders the graph back. That is what a `FolderCodec` is. Beyond the
trait it needs a few facts: state of its own (the learned schema, the body
configuration of [ADR-0460](./0460-markdown-body-properties.md), the
embeddings), open-time settings, generated views (`index.md`, `log.md`), a
visible-only walk, the store's value encoding, implicit key constraints,
and the sidecars older engines wrote. And markdown is part of the product
on every surface — the CLI, the Python wheel, the WASM build — so it
cannot become an installed extension.

## Decision

1. **The built-in codec, in its own crate.** `relate-codec-markdown`
   implements `FolderCodec` and links, among workspace crates, only
   `relate-core`, `relate-model` and `relate-markdown` — a boundary rule
   the boundary check enforces — so the same implementation runs in
   process or behind `relate-codec/1`, byte-identically. `relate-storage`
   links it as its built-in: a store whose snapshot format is `markdown`
   opens with it, with no registry, wire or provider, on every surface;
   `markdown` stays the user-facing name and its own snapshot codec kind.
   It declares `.md` files, asks for the ontology, refuses at
   `checkpoint` ([ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md)
   §1) so no commit is checked, walks visible files only, declares the
   `index.md` and `log.md` views, and leaves the open-time graph check to
   the open's tail. Its body configuration arrives when the codec is built.
2. **No markdown branch in the host.** Everything markdown needs is a
   trait member the wire carries too: its state, flattened into the
   sidecar; its views; its walk scope; the value-encoding marker; the
   vector-indexed properties, which keep embeddings out of its files;
   `implicit_keys`, the label → key-property pairs its state holds unique,
   installed as uniqueness constraints; and `legacy_rel_identities`. The
   host keeps no markdown-specific branch beyond reading a store an older
   engine wrote: the zero-write read-only open of an unbootstrapped vault
   ([ADR-0807](./0807-read-only-unbootstrapped-markdown-vault-load.md))
   and the legacy engine-directory adoption
   ([ADR-0623](./0623-engine-sidecar-dir-rename.md)) are folder-host
   steps.
3. **Compatibility.** A vault's files read and checkpoint byte-identically.
   Its sidecar keeps `codec: markdown` and the keys `learned`, `bodies`,
   `embeddings` and `exclude`, and adds only `guards_store_files`, which
   an older engine ignores. The `markdown.*` settings, the body-property
   flags and every markdown `OpenOptions` member are unchanged. A vault
   moves between v1.6.0 and this engine in both directions; a dirty WAL
   replays across the upgrade.
4. **Legacy identities, rewritten once.** An older sidecar keyed
   relationship ids by the markdown codec's own identity (source, type,
   target, properties). The load restores an id under the host's identity
   first, else once under the legacy one, so a dirty WAL lands on the same
   relationships; the next sidecar write records the host's identities.
   Until a sidecar says it guards the store's own files, the dirty-WAL
   guard compares the codec's files alone.
5. **The exclusion list is every folder store's.** `folder.exclude`
   ([ADR-0804](./0804-markdown-exclude-vault-walk.md), in the `folder:`
   section of [ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md)
   §2; `markdown.exclude` its alias) governs every folder store's walk: an
   excluded path is never offered to a codec
   ([ADR-0863](./0863-folder-codec-file-selection-and-spec-mappings.md)),
   and a patch writing one, by its spelling or its case-folded spelling,
   refuses the checkpoint. `SHOW SETTINGS` reports the resolved list as
   `relate.folder.exclude`, after the key that declares it.
6. **Behaviour that changes.**
   - Every markdown refusal reads `folder codec 'markdown': <kind>: …` —
     `malformed` for a file it cannot read (exit 1), `unsupported` for a
     graph its files cannot express.
   - A checkpoint refused for a missing label, a missing or colliding key,
     or a reserved file name is `unsupported`: the CLI exits 6 and network
     clients see the constraint-validation status, not a storage error.
   - Two parallel relationships of one source, type, target and
     properties refuse the checkpoint: a link list is a set, so they would
     write one link and reload as one. Two links resolving to one
     relationship in a file still load as one.
   - A vault's `relate.yaml` and committed ontology are guarded files:
     editing either while writes are pending refuses the open.

## Alternatives considered

- **Markdown as an installed extension.** The WASM and Python builds load
  no extension child, and markdown is part of the product on both.
- **Keep markdown inside `relate-storage`.** It would reach engine
  internals no wire-served codec has, and the trait would stop being the
  whole contract.
- **Keep a shared family layer under two implementations.** Two loads, two
  checkpoints and two vocabularies for one job.
- **Rewrite every older sidecar at open.** A read-only open writes nothing,
  and a dirty WAL must replay over the sidecar it was written against;
  reading the legacy identity once covers both.

## Consequences

- One load, one checkpoint, one guard and one journal path for every
  folder store; a fix lands once.
- The markdown codec is the proof that the trait is complete: nothing it
  does needs the host's help beyond the seam.
- Markdown refusals change class and text, and parallel identical
  relationships no longer collapse silently.
- Shipping markdown as an extension later would be a packaging change —
  the crate gains a stdio entry point — and a breaking one that needs its
  own decision.

## Later references

- [ADR-0875](./0875-markdown-vault-inference-and-label-guards.md) moves
  `MarkdownCodec`'s refusal point in §1 from `checkpoint` to `commit`
  ([ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md) §1) so
  `MarkdownCodec::check` refuses label-less nodes before the WAL append
  without adding any markdown branch to the host.
- [ADR-0947](./0947-incremental-folder-checkpoints-session-cache-and-drift-diagnostics.md)
  implements `MarkdownCodec::encode_incremental` over dirty and
  rekey-affected nodes beside the host's stat-first single-pass census and
  on-demand delta journal staging, falling back to full encode on bootstrap,
  load re-baseline, or config/schema changes.
