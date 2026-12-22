---
type: adr
area: engine
claim: ebf25b487d08210c4bd8c4720a1c5a4284b39963
name: 0738-ownership-marker-rename
status: proposed
tags:
  - storage
title: The ownership markers are `.relate.lock` and `.relate.writer`, adopted from the legacy spelling at open
REFERENCES:
  - "[[adr/0090-native-reset-role-and-durability]]"
  - "[[adr/0097-exclusive-storage-ownership]]"
  - "[[adr/0136-read-only-open]]"
  - "[[adr/0517-rename-to-relate]]"
  - "[[adr/0623-engine-sidecar-dir-rename]]"
---

# ADR-0738: The ownership markers are `.relate.lock` and `.relate.writer`, adopted from the legacy spelling at open

## Context

The native ownership markers — the identity file `.cypherlite.lock`
(typed `CYPHERLITE-LOCK-v1 root|wal` role bytes,
[ADR-0090](./0090-native-reset-role-and-durability.md)/[ADR-0097](./0097-exclusive-storage-ownership.md))
and the exclusive writer lease `.cypherlite.writer`
([ADR-0136](./0136-read-only-open.md)) — are the last on-disk spelling
of the pre-rename product name that a fresh store still creates.
[ADR-0517](./0517-rename-to-relate.md) §4 froze them as load-bearing
compatibility bytes and rejected a successor `.relate.lock` because it
would orphan every existing store; [ADR-0623](./0623-engine-sidecar-dir-rename.md)
then built the adoption that changed that calculus for the engine
sidecar directory (`.cypherlite/` → `.relate/`, one rename at the first
writable open) and deliberately left the markers: "renaming those is a
separate decision if ever taken." Every new store re-plants the old
name at its root and in its WAL directory, and a markdown vault user
sees the two files beside their hand-authored notes.

## Decision

- The markers are `.relate.lock` and `.relate.writer`; the role bytes
  are `RELATE-LOCK-v1 root\n` and `RELATE-LOCK-v1 wal\n`.
- A writable open adopts a legacy store in place — per directory (the
  root, a distinct WAL directory, an external `wal_dir`) and per file
  (the lock, the writer), each classified independently so a crash
  inside the window resumes:
  - legacy present, new absent → the file is **renamed** (the inode is
    preserved: a rename, never a replace), and a legacy-typed lock's
    bytes are retyped to the new role under the guard; an empty marker
    stays empty; foreign bytes refuse before any rename;
  - both spellings present → the open refuses closed with the hand
    repair (delete the stale legacy file);
  - new present with legacy-typed bytes → retype only, the torn-window
    resume;
  - a present entry that is not a regular file refuses closed.
- The guard is the writer lease at whichever spelling the directory
  carries — the legacy lease file when present (a live pre-rename
  writer, another process including an old binary, fails the open with
  `Error::Locked` instead of being renamed under), else the adopted
  one (the torn shape's resume: no legacy file remains, but the retype
  must still exclude a concurrent writable opener). The guard is
  nonblocking and dropped before the open's own lease re-takes the
  writer lease at the adopted spelling — the same drop-before-lease
  shape [ADR-0623](./0623-engine-sidecar-dir-rename.md)'s adoption
  uses. A store with no lease file at either spelling (the pre-marker
  fixture shapes) needs no guard: the no-replace rename refuses a
  raced-in adopted spelling. The adoption's pre-check reads the
  adopted lock's bytes without any lock — a pre-check must never
  contend with a live opener's or refuser's lock on a file it is only
  peeking at.
- Sequencing in the open: the **root leg adopts before the
  engine-directory adoption**, so that adoption's writer-lease guard
  finds the adopted spelling and never creates both; the **WAL leg
  adopts after the WAL path is resolved**, because the
  engine-directory rename may have just moved the tree the WAL markers
  live in.
- Read-only opens never adopt: any legacy marker presence at the root
  or WAL directory refuses closed, naming the one writable open that
  adopts it. A store with no markers at all keeps today's
  "requires an existing database" refusal.
- The nested-owner scan, the ancestor check, and the empty-root
  admission recognize both spellings — the scan case-insensitively, as
  today: a child store not opened since the upgrade must stay visible
  to the structural-safety refusals. This is the one bounded
  dual-read, at the safety seam; every identity, admission, and lease
  path reads the adopted spelling only.
- Reset and the offline `adopt_native_default_wal` compose the marker
  adoption first: both create markers, and creating the new spelling
  beside an un-adopted legacy one would leave the store refusing every
  later open.
- The frozen versioned fixtures keep their historical bytes: the
  golden-store tests copy the fixture, and the copy adopts.

## Alternatives considered

- **Keep the markers as [ADR-0517](./0517-rename-to-relate.md) §4
  froze them.** Rejected for the same reason [ADR-0623](./0623-engine-sidecar-dir-rename.md)
  moved the sidecar: the product ships under the new name, and every
  fresh store would keep re-planting the old one, permanently, in
  every store directory.
- **Dual-read at every site.** Rejected: every path constant, probe,
  and identity check would carry two spellings forever, to serve a
  store population the adoption empties at first writable open. The
  scan's both-spelling match is the one exception, because it guards
  structure (the nested-owner and reset-overlap refusals), not
  identity.
- **Rewrite the markers instead of renaming.** Rejected: a replace
  breaks the marker inode's stability — the same inode must survive
  adoption, because concurrent read-only holders lock it, and the
  stable files are never unlinked. A rename plus an in-place retype
  of 24 bytes preserves both.
- **Read-only opens adopt too.** Rejected: read-only cannot write, and
  adopting is a mutation. [ADR-0623](./0623-engine-sidecar-dir-rename.md)'s
  refusal shape applies.
- **Rename the files, keep the `CYPHERLITE-LOCK-v1` role bytes.**
  Rejected: half the de-brand, and the typed admission would forever
  accept two byte strings that mean the same role — a second
  vocabulary for one fact.

## Consequences

- Existing stores migrate silently at their first writable open after
  the upgrade; a read-only open of an un-adopted store refuses naming
  that repair. A crash inside the adoption window leaves a resumable
  shape — the legacy file still present, or the renamed file still
  carrying legacy bytes — and the next writable open finishes it; no
  torn state.
- The marker inode survives adoption (a rename); the open path still
  never rewrites a marker it recognizes at the adopted spelling — the
  adoption's retype is the one deliberate rewrite of legacy-typed
  bytes, and reset remains the explicit migration barrier for empty
  legacy markers. A read-only open racing the adoption instant fails
  closed and succeeds on retry.
- The rename-residuals keep-list still matches every remaining
  old-name occurrence: the legacy spellings remain in code as the
  adoption's inputs, beside the sidecar's.
- The retype runs under the shared-identity write primitive (the
  Windows lock-transition-aware one); the marker rename itself is not
  parent-dir-fsynced, matching [ADR-0623](./0623-engine-sidecar-dir-rename.md)'s
  shortcut — a crash inside the window re-adopts.
- Docs present the new spellings as the store's markers, with the
  legacy spelling as the adopted-away transition state; the docs
  vault's ignore patterns gain the new marker names.
- Old binaries keep opening un-adopted stores; after a store adopts,
  an old (terminal-channel) binary opening it creates a fresh legacy
  lease inode and coordinates with nothing. Mixed old/new binary
  concurrent writable opens on one store are unsupported — the same
  clean-break stance [ADR-0517](./0517-rename-to-relate.md) §1 took
  for every other surface.
