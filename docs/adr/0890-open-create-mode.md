---
type: adr
area: engine
claim: a5aae454953bad1a21f01dbbaffdac8c0ccce9ba
date: 2026-12-11
deciders: the maintainers
name: 0890-open-create-mode
status: accepted
tags:
  - api
  - storage
title: A create mode on the open options — IfMissing, MustExist, MustNotExist
REFERENCES:
  - "[[adr/0136-read-only-open]]"
  - "[[adr/0161-exclusive-destination-creation]]"
  - "[[adr/0836-wasm-bundle-bytes]]"
  - "[[adr/0884-read-only-open-admits-a-store-with-no-wal-segment]]"
---

# ADR-0890: A create mode on the open options — IfMissing, MustExist, MustNotExist

## Context

A writable open creates a missing store: `Database::open("users/ada.rl")`
on a path that does not exist makes an empty store there
([ADR-0136](./0136-read-only-open.md) made the read-only modes the only
ones that never create). An embedder that serves one `.rl` store per user
needs the opposite for its read paths: a request for a user with no store
must fail, not mint one. The workaround is to stat, take its own lock and
open, which leaves a window — the store deleted between the check and the
open is silently recreated empty — and a read-only handle is no
substitute, because it cannot share a `.rl` bundle with the process's own
writable handle.

What exists today:

- **Rust.** `OpenOptions` carries the mode (`OpenMode`: `Writable`,
  `ReadOnly`, `Follow`, `Ephemeral`) and no creation knob. The storage
  layer already has the three-way shape for its own purposes: its
  `OpenMode` is `OpenOrCreate`, `ReadOnly` and `CreateExclusive`
  ([ADR-0161](./0161-exclusive-destination-creation.md)), the last used by
  clone, snapshot and restore. Only `Database::open_with` cannot reach
  `CreateExclusive`, and nothing reaches "writable, never create".
- **Errors.** A missing store under a read-only open is `Error::Storage`
  with the text "read-only open requires an existing database" (the
  checkpointed-store-without-a-segment case of
  [ADR-0884](./0884-read-only-open-admits-a-store-with-no-wal-segment.md)
  is a different, admitted shape). An existing destination under
  exclusive create is the typed `Error::DestinationExists`
  ([ADR-0161](./0161-exclusive-destination-creation.md)). Both reach the
  bindings as the one kind `StorageError`, so a caller cannot tell "no
  such store" or "store already there" from any other storage failure
  without reading the message.
- **Atomicity.** The exclusive create is already race-free on both
  physical forms: a `.rl` host file is created with `create_new(true)`,
  no fallback to an existing entry and no symlink followed; a native
  directory is created with an exclusive `mkdir`. A VFS pool has no path,
  so the contract is that the pool holds no entry
  ([ADR-0836](./0836-wasm-bundle-bytes.md)).
- **C ABI and clients.** The C ABI has no options struct: three entry
  points — open, `open_read_only`, open-from-bytes — and Python's
  `connect` exposes `read_only` and `preview` only. The only open option
  any client exposes today is `read_only`.

## Decision

1. **One three-way enum, not a bool.** `OpenOptions` gains
   `create: CreateMode`, with `IfMissing` (the default, today's
   behaviour), `MustExist` and `MustNotExist`. A `create: bool` cannot say
   "fail if it is already there", which is the atomic create-only-if-new
   the same reporter needs, and the two needs are one axis: whether the
   open may create, and whether it may adopt.
2. **Which modes consult it.** The writable open is the one that creates,
   so it consults all three values. `ReadOnly`, `Follow` and `Ephemeral`
   already never create, which is `MustExist`: they accept `IfMissing` and
   `MustExist` as the same behaviour and refuse `MustNotExist` with a
   semantic error — a read-only open of something that must not exist
   contradicts itself, and the enum makes the contradiction visible
   instead of silently meaning "read-only". The caller-supplied-VFS open
   takes the same values: `MustNotExist` is the empty-pool contract of
   [ADR-0836](./0836-wasm-bundle-bytes.md), `MustExist` a pool holding at
   least one entry. `:memory:` is never preexisting: `MustExist` is
   refused as not found, `MustNotExist` succeeds.
3. **Two typed errors, two kinds.** A `MustExist` open of a missing store
   fails with a new typed `Error::StoreNotFound { detail }` carrying the
   path (rendered `storage error: store not found: <path>`, the
   `DestinationExists` precedent). A `MustNotExist` open of an existing
   store fails with the existing `Error::DestinationExists`. In the
   bindings' error channel they get their own kinds, `StoreNotFound` and
   `StoreAlreadyExists`, under the unchanged `SemanticError` class, so a
   consumer that reads only the class sees what it saw before and one that
   reads the kind can branch. The kinds reach every surface through the
   one classification table: the C ABI's `error_json`, Python's `.kind`
   (both map to the DB-API `OperationalError`, the exception
   `StorageError` raises today), and the Node and other clients' error
   objects. Clone, snapshot and restore raise the same `DestinationExists`
   and gain the same kind — decided: their `kind` token changes from
   `StorageError` to `StoreAlreadyExists`, with the class and the message
   text unchanged. It is a user-visible change: it ships with a changelog
   fragment, and the client docs and tests that pin the old token move
   with it.
4. **`MustExist` is a refusal to create, not a check.** The open path
   never issues a create call: the native writer lease opens the existing
   identity marker without `O_CREAT`, and a `.rl` host file is opened
   without create. A store deleted between a caller's own check and this
   open therefore fails with `StoreNotFound` from the open itself, never
   recreated empty — the reporter's window closes by construction, not by
   narrowing it. A zero-length `.rl` file is not a store (the same
   emptiness refusal the read-only open raises), so `MustExist` reports it
   as not found; `IfMissing` initialises it as today.
5. **`MustNotExist` reuses ADR-0161's exclusive create, atomic on both
   forms.** A `.rl` path is created with `create_new(true)` and no
   fallback, a directory with the exclusive `mkdir`; any existing entry —
   file, directory, or a symlink raced in — fails with
   `DestinationExists`, and of N concurrent opens exactly one succeeds and
   the rest see the typed error. A failure after the create removes what
   this open created, as clone does. No new storage primitive is needed
   beyond a writable `MustExist` construction beside the storage layer's
   `OpenOrCreate`, `ReadOnly` and `CreateExclusive`.
6. **C ABI first, one new entry point.** The ABI has no options struct and
   this ADR does not add one for a single knob. It adds
   `relate_database_open_with_create(uri, relate_create_mode, out,
   error_json)` with `relate_create_mode` the enum
   `RELATE_CREATE_IF_MISSING = 0`, `RELATE_CREATE_MUST_EXIST = 1`,
   `RELATE_CREATE_MUST_NOT_EXIST = 2` (explicit values, so the ABI never
   depends on declaration order); `relate_database_open` is unchanged and
   means `IF_MISSING`. An unknown enum value is a refused call. The
   vendored Go header changes with it. Python gains
   `connect(..., create="if_missing" | "must_exist" | "must_not_exist")`
   beside `read_only` (the string spelling the other keyword values use;
   an unknown value is a `ProgrammingError`). The other clients wrap the
   C entry point as each next exposes open options; their parity is
   tracked per client and does not hold the Rust, C ABI and Python
   change.
7. **No CLI or serve flag.** The CLI's `--read-only` and `serve
   --read-only` already never create a missing store, which is the CLI-side
   need; the embedder's need is the library's. A flag can follow a request.
8. **Defaults and compatibility.** `OpenOptions::default()`,
   `Database::open` and every existing open entry point mean `IfMissing`
   and behave exactly as before. `OpenOptions` is built with struct-update
   syntax across the workspace; the new field defaults without touching
   callers.

## Consequences

- A per-user store server reads with `MustExist` and creates with
  `MustNotExist` (a duplicate-create race is a typed error, not a silent
  adopt), with no stat/lock/open dance and no delete window.
- The write side of one `.rl` bundle still admits one process-wide writer
  ([ADR-0136](./0136-read-only-open.md)); this ADR does not change how a
  read-only handle shares a bundle with a writer.
- Clone, snapshot and restore errors change kind token (Decision 3), a
  decided, user-visible change for consumers that match the token.
- The spec gains the enum and the two kinds per surface (Rust, C, Python);
  each carries a runnable example, and the race (N concurrent
  `MustNotExist` opens, one winner; a delete between a check and a
  `MustExist` open, never recreated) is a test on both physical forms.

## A directory store with parts and no manifest is damaged

A directory store records its snapshot in `manifest.json`; the Parquet
parts under `nodes/` and `relationships/` publish before the manifest
that selects them. An absent manifest therefore means a fresh store only
when no part exists beside it. When generated parts, an ontology document (or a legacy monolith
object) exist and `manifest.json` does not, the store is damaged, not
empty: reading it as empty would let the next writable open's orphan
sweep delete every part. This follows the zero-length `.rl` ruling below
— between "not found" and "invalid store file", refused, never opened as
empty.

- Every open mode (writable, read-only, follow, a clone or snapshot
  source) refuses it with the typed storage error, naming the missing
  `manifest.json` and the recovery: restore the manifest from a backup,
  or, after checking `wal/` holds nothing needed, remove the stray part
  files.
- The refusal also covers the crash window before the first checkpoint's
  manifest publishes: the parts exist, the manifest does not, and the
  store is refused rather than guessed at.
- A directory with no part files opens as a fresh store as before. A
  store with a manifest takes the existing path; the check runs only when
  the manifest is absent, so a healthy open pays nothing.
- A manifest that names a part which is gone keeps its existing
  `missing manifest shard` refusal, and the manifest is left unchanged.

## The zero-length `.rl` ruling (resolved at acceptance)

Whether a zero-length `.rl` file under `MustExist` is "store not found"
or a distinct invalid-store-file error. Resolved: it sits between the
two — a crashed or aborted create left something addressable there — so
the refusal is the invalid-store-file family, the same
`not a Relate .rl bundle (missing magic MDBCLB01)` the load raises for
present-but-wrong content. It is never initialized as a fresh store
(the writable `IfMissing` open keeps doing that, unchanged) and never
reported as not found: a server that maps not-found to an unknown user
must not see a truncated store as a missing one. The pre-acceptance
engine treated a zero-length host file as an uninitialised bundle — one
fact, the same as a missing path — in every mode that does not
initialise it:

| Open | Zero-length `.rl` today | Missing path today |
| --- | --- | --- |
| Writable, `IfMissing` (default `open`, `serve`) | initialises it as a fresh store | creates it |
| `ReadOnly` (library, CLI `--read-only`, `serve --read-only`) | refused: `read-only open requires an existing database` | refused: `database not found` / the same text |
| Clone or snapshot source (frozen read-only) | refused, the same text | refused |
| Exclusive create (clone destination, `MustNotExist`) | refused: the entry exists (`destination already exists`) | creates it |
| Ephemeral bytes (`open_bundle_bytes`, empty buffer) | refused, the same text | not applicable |

A non-empty file that is not a bundle is already a distinct error in
every mode (`not a Relate .rl bundle (missing magic MDBCLB01)`; a
truncated bundle fails its own check), so the invalid-store-file error
exists today for content that is present and wrong, and the
zero-length file joins it. The `MustNotExist` row already counts the
entry as one that is there, unchanged. The directory-parts rule above
follows the same ruling: present-but-damaged is refused, never guessed
at.
