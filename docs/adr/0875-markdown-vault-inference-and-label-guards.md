---
type: adr
area: engine
claim: 1f1040d8aa09704650adbcd0924d201612393a6b
date: 2026-12-10
name: 0875-markdown-vault-inference-and-label-guards
status: accepted
tags:
  - checkpoint
  - markdown-vault
title: The markdown vault's key inference skips body properties, bounds file names, and refuses label-less commits
REFERENCES:
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0460-markdown-body-properties]]"
  - "[[adr/0765-uniqueness-checked-at-the-write]]"
  - "[[adr/0806-vault-label-keys]]"
  - "[[adr/0837-folder-codec-commit-gate-and-ontology]]"
  - "[[adr/0877-markdown-is-the-built-in-folder-codec]]"
---

# ADR-0875: The markdown vault's key inference skips body properties, bounds file names, and refuses label-less commits

## Context

[ADR-0406](./0406-markdown-vault-snapshot-codec.md) §2 infers a new label's
key property — `name`, then `title`, then the alphabetically first property
every entry carries as a string — and the checkpoint derives the node's
file name by sanitizing that property's value. [ADR-0460](./0460-markdown-body-properties.md)
then declared body properties: ordered prose sections rendered as the
note's text. The two rules never met. On a label that carries neither
`name` nor `title`, the inference's candidate set still contains the
label's body properties, so prose becomes the key and its text becomes the
`.md` file name — and neither the sanitizer nor the folder host's patch-path
rule bounds segment or path length, so the checkpoint's apply fails with
the operating system's file-name-too-long error only after the
copy-on-write journal staged and the deletions ran. Every later checkpoint
of that store fails the same way: the vault cannot publish again until the
offending node is edited in-session, and the failure the user sees is an OS
error naming no node, no property, and no remedy.

[ADR-0406](./0406-markdown-vault-snapshot-codec.md) §6 and
[ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md) §1 kept the
markdown codec's refusal point at `checkpoint`, refusing a label-less node
only when a checkpoint encodes ("the markdown vault requires at least one
label"). Nothing refuses it at commit. A bare `CREATE (n)`, a bare variable
in a `CREATE` pattern, a `REMOVE` stripping a node's last label, or a
failed batch commits a node with no labels, and from then on every
checkpoint of the store refuses — the same class of wedge
[ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md) §1 built the
folder-codec commit gate to close.

## Decision

Four guards, each at the seam that owns its fact, preserving
[ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md) §2's
no-markdown-branch-in-the-host invariant:

1. **The inference never offers a body property.** The one inference core
   both codec sides consult takes the label's resolved body-property
   configuration and skips every name in `is_body_property(label, name)` —
   the fixed `name` and `title` candidates included, so a label configured
   `Label=name` as body never names files by its prose. A label whose only
   string properties are body properties falls to the `name` fallback and
   the checkpoint's authored missing-key refusal fires at plan time, naming
   the node, the property, and the ontology `key: true` remedy, with no
   file touched.
2. **A body property is never the key at resolution either.** Both codec
   sides refuse when a label's resolved key property is one of its body
   properties — covering the `name` fallback and a learned key the sidecar
   recorded before the exclusion existed. The checkpoint refuses in
   `key_choice`; the load refuses in a dedicated label-key stage walking
   the parsed files directly (so stale sidecar keys for absent labels can
   never mask walked labels). Both refusals carry the ontology `key: true`
   remedy.
3. **Produced file names and folder paths are bounded before the apply.**
   `relate-model::folder_codec` defines the shared host↔codec bounds:
   - `MAX_COMPONENT_BYTES = 255` (the `NAME_MAX` of ext4, APFS, NTFS);
   - `ATOMIC_TEMP_SUFFIX_BYTES = 37` (`".tmp-"` plus 32 lowercase hex
     digits, pinned against `relate-storage`'s `vfs::temp_path` producer by
     unit test);
   - `MAX_FILE_NAME_BYTES = MAX_COMPONENT_BYTES - ATOMIC_TEMP_SUFFIX_BYTES`
     (218 bytes);
   - `MAX_FOLDER_PATH_BYTES = 512` (safely under macOS's 1024-byte
     `PATH_MAX`, root included).

   `relate-markdown::sanitize_label` enforces `MAX_COMPONENT_BYTES` per
   segment; `relate-codec-markdown`'s `derive_key_name` enforces
   `MAX_STEM_BYTES = MAX_FILE_NAME_BYTES - NODE_FILE_SUFFIX.len()` (215
   bytes) on the final segment; `plan_node` enforces
   `MAX_FOLDER_PATH_BYTES` on the whole composed path — each returning an
   authored `unsupported` refusal carrying the ontology `key: true` remedy.
   `relate-storage`'s `check_patch_path` enforces the same bounds for every
   folder codec as defense-in-depth before `apply_journaled` runs.
4. **The markdown codec checks commits for label-less nodes.**
   `MarkdownCodec` declares `RefusalPoint::Commit` (revising
   [ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md) §1's
   `RefusalPoint::Checkpoint`), and its `FolderCodec::check` refuses any
   node in `GraphDelta::nodes` carrying no labels with `CodecError::unsupported`
   — sharing the same `labelless_node_refusal` constructor the checkpoint
   plan uses. Every write path (autocommit, explicit transactions,
   `CALL { … } IN TRANSACTIONS`, bulk loads) crosses the host's
   [ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md) commit gate
   before the WAL append, with no markdown-specific branch in the host; the
   `unsupported` refusal classifies as a caller-facing constraint
   validation failure on CLI, Bolt, HTTP and MCP. Historical WAL replay at
   open never crosses the commit gate, so a store written by an older build
   still opens and its label-less nodes stay deletable in-session. On a
   read-only or ephemeral checked folder store, `CommitTicket::admit` checks
   `ensure_writable` before invoking the folder check so read-only writes
   keep answering `WriteOnReadOnlyAccessDatabase`.

## Alternatives considered

- **Hash or truncate over-long inferred names.** Rejected: the file name
  is the sanitized key value, the identity the load mirrors — a derived
  hash is a name the next open cannot attribute, and truncation silently
  collides. An authored refusal with the pin-a-key remedy is the honest
  form.
- **Fall back to an internal node id for labels with no usable key.**
  Rejected:
  [ADR-0406](./0406-markdown-vault-snapshot-codec.md) §2 already decided
  there is no `_n<id>` fallback form and no `_nid` key: identity is
  data-derived or the write is refused.
- **Add a markdown-only commit hook in the facade instead of using
  `RefusalPoint::Commit`.** Rejected:
  [ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md) §2 bans
  markdown branches in the host, and
  [ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md) §1 already
  owns the commit gate, transaction-boundary rollback, pipelined-batch
  disabling, and caller-facing error classification for every folder codec.

## Consequences

- A label whose properties are all body sections (or all non-string) no
  longer infers a prose key: the checkpoint refuses at plan time with the
  missing-`name` error and the ontology key remedy.
- A body property named `name` or `title` (or any name a label's resolved
  list carries) can no longer serve as that label's key: both the
  checkpoint plan and the open refuse with the key-pin remedy instead of
  silently overwriting prose with the filename.
- A node file stem past 215 bytes or a composed vault path past 512 bytes
  refuses at plan time (and at the folder host's patch-path check for every
  folder codec) with an authored refusal rather than failing mid-apply with
  `ENAMETOOLONG`.
- A markdown store's commit now crosses the [ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md)
  commit gate: label-less writes refuse before reaching the WAL, commits
  serialize through the store's turn, pipelined write batches do not open
  on markdown stores, and more than 1024 pending nodes request a
  checkpoint.
- A WAL segment written before this ADR holding a label-less node still
  replays at open; deleting the node in-session passes `check` and
  restores clean checkpointing.
