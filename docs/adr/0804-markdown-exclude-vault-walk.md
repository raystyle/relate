---
type: adr
area: engine
claim: 780047c06f0610db741f688c21f335f9f46bcce9
date: 2026-12-07
deciders: Relate maintainers
name: 0804-markdown-exclude-vault-walk
status: accepted
tags:
  - checkpoint
  - storage
title: "relate.yaml markdown.exclude: vault paths the walk never admits"
REFERENCES:
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0746-vault-open-refuses-unparseable-frontmatter]]"
---

# 0804: relate.yaml markdown.exclude: vault paths the walk never admits

## Context

A markdown vault loads every non-hidden, non-reserved `.md` file
([ADR-0406](./0406-markdown-vault-snapshot-codec.md) §4), and since
[ADR-0746](./0746-vault-open-refuses-unparseable-frontmatter.md) a single
file whose frontmatter does not parse — or disagrees with a declared key —
refuses the whole open. Vaults that hold untrusted raw drops beside their
graph (a wiki starter's clipped articles, templates, exports) are held
hostage to their worst drop: one pasted `@handle` value closes the store.
The only escape today is renaming the directory to hidden, which fights
the tooling that syncs those folders.

## Decision

1. **The key.** `markdown.exclude: [pattern, …]` — the `markdown:`
   namespace's second key beside `markdown.ontology`
   ([ADR-0719](./0719-store-committed-config-file.md) decision 2): a list
   of vault-root-relative glob patterns. Each pattern validates and
   canonicalizes through the VFS's own segment policy — non-empty, no
   `..` segments, backslashes, absolute paths or drive prefixes — and a
   bad pattern refuses the open naming the file, on every codec (the
   namespace's shape validates store-wide; its semantics are the markdown
   codec's alone, inert elsewhere).
2. **The dialect.** Patterns are `/`-separated segments, matched
   case-sensitively against the walked vault-relative path: `*` matches
   any run within one segment, `?` one character, and a whole `**`
   segment matches zero or more segments. A pattern that matches a path
   or any of its ancestor directories excludes it — naming a directory
   keeps its whole subtree out of the walk.
3. **One admission policy, resolved once at open.** The load's own
   one config read — inside the open, where a `.rl` bundle's imported
   in-band copy is already visible (ADR-0719 decision 8), the only
   read that can be the one read — resolves the effective list beside
   the locator, and the open threads it into every walk role: the
   load's parse, the external-write guard, the checkpoint's census,
   view regeneration, pruning and journal, and the store's
   logical-byte accounting. The engine-authored sidecar records the
   resolved list beside the file stats it produced (an engine that
   does not know the field ignores it), so the checkpoint's census
   compares against the walk that recorded it; the dirty-WAL guard
   reads the same value the load's walk admitted, never the sidecar's
   copy, so an edited list cannot pass an older expectation over a
   differently-admitted base. A Follow session freezes the open's
   resolution and threads it into its gap reloads — an edited file
   changes the next open, never the session (the preview set's own
   mid-follow rule). An edited list takes effect at the next open as
   ordinary drift (re-baseline).
4. **Excluded paths are outside the engine's vault surface entirely**:
   never parsed (so a malformed-frontmatter drop under one cannot refuse
   the open — ADR-0746's refusal is scoped to admitted files), never
   stat'ed by the walk (a symlink or control-byte name inside one
   refuses nothing), never guarded, journaled, rendered into, pruned, or
   counted.
5. **The write side fails closed.** A checkpoint whose plan would write a
   node file or a generated view into an excluded path refuses, naming
   the path and pattern — data the next open cannot read back is never
   silently dropped. The gate tests two spellings: the byte-exact match
   (the walk's semantics, §2) and the codec's identity fold of both
   sides — a case-insensitive or normalizing filesystem lands a case-
   or normalization-variant path **inside** the excluded subtree
   physically, where the next open's walk drops it, so the fold match
   refuses it up front. Fail-closed direction: a variant write a
   case-sensitive filesystem would have kept may be refused; one any
   filesystem drops never passes.
6. **`SHOW SETTINGS` reports the resolved list** on the markdown store
   that declared it — one row while non-empty, none while empty (the
   preview rows' rule, ADR-0719 decision 6), description naming the file.
   The published JSON Schema gains the key, under its drift guard.

## Alternatives considered

- **Hidden directories only (today's escape)** — rejected: renames the
  user's folders and fights the sync tooling that owns them; the drops
  are visible content the vault keeps beside its graph on purpose.
- **Load-side tolerance: skip only files that fail to parse** — rejected:
  ADR-0746's rejected silent fallback again, now per-file; the exclusion
  is a path-class decision the store owner declares, not a guess the
  engine makes about which half-loaded nodes to serve.
- **Excluding at load only (still guarded and written)** — rejected:
  parallel state — every excluded-file edit would trip the external-write
  guard and the checkpoint could plan files into paths the next open
  ignores; one policy covers every walk role or none of this holds.
- **An env var or a typed opt-in** — rejected: the exclusion must travel
  with the store (machine-independent content policy, ADR-0719 decision
  7's charter), not ride a machine.
- **Full gitignore semantics (`!` negation, trailing-slash dir-only,
  anchoring)** — rejected: a second dialect to learn for no walk the
  vault actually takes; `*`/`?`/`**` plus the ancestor rule covers the
  ask in one small grammar.

## Consequences

- A vault can hold untrusted drops beside its graph without the store
  refusing on their contents; `markdown.exclude` is the declared
  boundary, committed in version control and reviewed like the schema
  (ADR-0719's trust boundary, extended to content admission).
- Excluded subtrees are invisible to the engine in both directions: an
  edit there is not drift, and a node whose label directory is excluded
  fails the checkpoint that would materialize it — the error names the
  remedy (move the node or change the list).
- The sidecar's manifest carries the resolved list; an older engine
  ignores the field and walks unexcluded (its own behavior, loudly, on
  malformed drops).

## Later references

- [ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md) makes the
  list every folder store's: declared as `folder.exclude` (the `folder:`
  namespace of
  [ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md), with
  `markdown.exclude` its alias), it governs every folder store's walk, and
  the write gate is the folder host's, over every patch path. `SHOW
  SETTINGS` reports the list as `relate.folder.exclude`, the name of the
  key that declares it.
