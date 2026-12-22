---
type: adr
area: engine
claim: 17cb6de7f89146bd8dcc11e8c2769eae4d34e314
date: 2026-12-09
deciders: the maintainers
name: 0854-legacy-store-migrates-at-first-publishing-checkpoint
status: accepted
tags:
  - storage
  - wal
title: "A legacy store migrates at the first publishing checkpoint, not at open: a session that commits nothing leaves it byte-identical, a WAL fence keeps older releases out once it is written"
REFERENCES:
  - "[[adr/0089-immutable-checkpoint-shard-publication]]"
  - "[[adr/0114-wal-recovery-rejects-undecodable-records]]"
  - "[[adr/0127-store-version-compatibility]]"
  - "[[adr/0136-read-only-open]]"
  - "[[adr/0553-wide-columns-are-the-parquet-checkpoint-format]]"
  - "[[adr/0646-checkpoint-nothing-to-publish-writes-nothing]]"
  - "[[adr/0735-vector-compact-durable-encoding]]"
  - "[[adr/0818-promoted-vector-parquet-columns]]"
---

# 0854: A legacy store migrates at the first publishing checkpoint, not at open

## Context

[ADR-0127](./0127-store-version-compatibility.md) Decision 4 migrates a
store with a legacy version marker on every writable open of a durable
store: load with the legacy reader, checkpoint at the current format,
rotate the WAL to a current magic, recycle the old segments — before the
first query is served, whether or not the session ever commits.
[ADR-0646](./0646-checkpoint-nothing-to-publish-writes-nothing.md) §3
leaves that migration out of the nothing-to-publish skip, and
[ADR-0818](./0818-promoted-vector-parquet-columns.md) restates it for the
wide-column manifest versions.

The consequence is that a session which only reads rewrites the store.
Its bytes change, a checksum or a version-controlled copy goes stale, and
a release that wrote the store can no longer open it: there is no
downgrade path. A read-only open ([ADR-0136](./0136-read-only-open.md),
ADR-0127 §7) never migrates and stays the supported way to read an older
store untouched; the gap is the writable open that happens to commit
nothing, for example a CLI run beside a library pinned to the older
release.

The migration is also redundant at open. Every codec's writer stamps the
current version and the Parquet writer re-encodes every part over a legacy
manifest ([ADR-0553](./0553-wide-columns-are-the-parquet-checkpoint-format.md)),
so the first checkpoint that publishes performs the same upgrade.

## Decision

1. **The migration moves to the first publishing checkpoint.** A writable
   open of a durable store with a legacy marker migrates at open only when
   the open has something to publish — the same predicate the
   nothing-to-publish skip uses, the WAL holding an uncheckpointed tail
   ([ADR-0646](./0646-checkpoint-nothing-to-publish-writes-nothing.md)).
   Otherwise the store is left as it is: a session that commits nothing
   writes nothing, and the close path's existing skip leaves the snapshot
   alone. The first checkpoint that publishes (a commit followed by any
   checkpoint trigger, or an explicit `Database::checkpoint()`) writes the
   current format through the ordinary writer, with the manifest-last
   publication of [ADR-0089](./0089-immutable-checkpoint-shard-publication.md).
2. **The append handle keeps the older release out once the store is
   written.** No record is appended to a segment under a magic an older
   release also reads (`MDBWAL01`, `MDBWAL02`): the first append on such a
   segment rotates to a fresh segment under this binary's write magic
   (`MDBWAL03`, or `MDBWAL04` while the ontology is held). The older
   release refuses that magic before touching a byte
   ([ADR-0114](./0114-wal-recovery-rejects-undecodable-records.md),
   [ADR-0735](./0735-vector-compact-durable-encoding.md) §6), so a crash
   before the checkpoint never leaves records it could replay against the
   legacy snapshot. The rule belongs to the append handle, not to one open
   path, so every writer inherits it — a writable open and a follower
   promoted to the writer alike. It rotates even over an empty segment, as
   ADR-0127 §5 requires of a legacy magic, and costs one extra segment
   file, once.
3. **What stays.** Read-only opens never migrate; `:memory:` has nothing to
   migrate; an unreadable marker fails at the ADR-0114 gate before any
   byte changes; migration remains hands-off and forward-only, with no
   downgrade path once a commit lands. A crash after the first commit and
   before the checkpoint reopens at the legacy snapshot plus the fenced
   tail, which has a tail to publish and so migrates at that open.
4. **Superseded text.** ADR-0127 Decision 4's "before a single query is
   served" no longer holds for a store with nothing to publish;
   ADR-0646 §3's "never skips" and ADR-0818's "at open" read as "at the
   first publishing checkpoint". Each takes a later-references note.

## Alternatives considered

- **Status quo** (migrate at every writable open). Predictable single
  moment of upgrade, but a read changes bytes and strands pinned older
  releases. Rejected.
- **Explicit opt-in upgrade**, as Neo4j 4.x gated on a setting and Neo4j 5
  does with an admin migrate command. Safest for mixed versions, but an
  embedded engine has no operator, only the current writer exists, so a
  writable open of an unmigrated store would have to refuse writes until
  an upgrade verb exists on every surface. That reverses ADR-0127's
  hands-off contract; rejected, though nothing here precludes adding the
  verb later.
- **Defer without the fence.** New records would land in a segment the
  older release still reads, so a crash before the checkpoint leaves
  records it may fail to decode or replay with different semantics
  against the legacy snapshot. Rejected: the fence is what makes the
  deferral crash-safe.
- **Fence only while the snapshot is known to be legacy.** Needs the
  snapshot marker at every place an append handle is built; the follower
  promotion builds one without it. Rejected for the unconditional rule,
  which is harmless over a current snapshot (an older release refuses the
  manifest version anyway) and cannot be bypassed by a new constructor.

## Consequences

- A read through a writable open leaves an older store byte-identical and
  readable by the release that wrote it; the first commit is the point of
  no return, now at a moment the user chose.
- The first checkpoint after a legacy open pays the one-time re-encode
  instead of the open; open latency on a legacy store drops accordingly.
- Tests pin the byte-identical open (Native directory and single-file
  bundle), the fence on `MDBWAL01` and `MDBWAL02` segments, the crash
  window, and that a read-only open never rewrites on any surface.
