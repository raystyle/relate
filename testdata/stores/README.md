# Golden stores

Small stores committed in a released on-disk format, one versioned set per
generating release (ADR-0114 §3). They are the compatibility fixtures for
later format ADRs: a reader must keep opening every set here, and a later
format ADR (e.g. ADR-0120's `MDBWAL02` / manifest v4 / `value_encoding` 3)
adds a new set next to the existing ones. **A set is never regenerated in
place.**

Under ADR-0127's migrate-on-open contract, a fixture whose markers are
readable but no longer current is also a migration fixture: opening a
**copy** of it upgrades the copy to the current format in place. There is
one legacy reader per readable version plus the current writer, and
migration is the single open flow — legacy-reader load, WAL replay,
current-format checkpoint, WAL rotation — on the handles already open; the
migration report is internal (`pub(crate)`) and no log line is emitted.
The golden tests always copy a fixture into a temporary directory before
opening, so the committed bytes here stay at their generating release's
format. Both committed sets are already at the current format, so opening
either one performs no migration.

## v0.8.0/

Written by CypherLite `v0.8.0`
(commit `2397a5daf0e06ffe1dc61d9d18e5d9eef3221980`). Every store holds the
same graph and catalog: a checkpoint, then a WAL tail (the generator
dropped the database without a final checkpoint).

- `parquet/` — Native directory, Parquet snapshot codec.
  Format markers: `manifest.json` `"format_version": 3`,
  `wal/*.log` segments starting with `MDBWAL01`, `.cypherlite.lock`
  (root role) and `wal/.cypherlite.lock` (wal role) marker files.
- `json/` — Native directory, JSON snapshot codec.
  Format markers: `graph.json` `"value_encoding": 2`, `manifest.json`
  `"codec": "json"`, `MDBWAL01` WAL segments, the same two lock markers.
- `graph.cl` — single-file bundle (ADR-0074), Parquet snapshot codec.
  Format markers: virtual `manifest.json` `"format_version": 3` and
  `MDBWAL01` WAL segments inside the bundle; the host file starts with
  `MDBCLB01`.

The marker files keep the pre-rename spelling (`.cypherlite.lock`,
`CYPHERLITE-LOCK-v1 root|wal` role bytes) as frozen fixture bytes; the
golden tests' copy adopts them at its first writable open
([ADR-0738](../../docs/adr/0738-ownership-marker-rename.md)).

Content (asserted by `relate/relate/tests/golden_stores.rs`):

- Schema: range index `person_name`, vector index `person_embedding`
  (3 dimensions, cosine), fulltext index `person_bio`, uniqueness
  constraint `person_email_unique`, existence constraint
  `person_name_exists` — all on `:Person`.
- Databases: `analytics` (created) and `staging` (WAL tail only);
  `neo4j`'s default language altered to `CYPHER 5`.
- Graph: `:Person:Scientist` node `Ada` and `:Person` node `Charles`,
  joined by a `KNOWS` relationship with properties. Node properties cover
  string, integer, float, boolean, list, date, datetime with offset,
  duration, localtime, point, and vector values.
- WAL tail (records above the snapshot's `checkpoint_lsn`): `CreateNode`,
  `CreateRel`, `SetNodeProp`, `RemoveNodeProp`, `SetRelProp`, `AddLabels`,
  `RemoveLabels`, `DeleteNode`, `DeleteRel`, `PutDatabase`, plus
  `CreateIndex`/`DropIndex` for a scratch index.

### Regenerating (only for a new set, never in place)

The generator is the ignored `write_golden_stores` test in
`relate/relate/tests/golden_stores.rs`. It runs against a detached
worktree at the generating tag so concurrent edits in the main tree cannot
leak into the fixtures:

```sh
git worktree add --detach /tmp/relate-v0.8.0 v0.8.0
cp relate/relate/tests/golden_stores.rs \
  /tmp/relate-v0.8.0/relate/relate/tests/
cd /tmp/relate-v0.8.0
RELATE_GOLDEN_STORES_OUT=<repo>/testdata/stores/v0.8.0 \
  cargo test -p relate --test golden_stores write_golden_stores \
  -- --ignored --exact --nocapture
cd <repo> && git worktree remove /tmp/relate-v0.8.0
```

The generator panics when `RELATE_GOLDEN_STORES_OUT` is unset or names
a non-empty directory.

## v0.16.0/

Written by CypherLite `v0.16.0`
(commit `ca84dd937eabe18ac84be5e9578f53c4c9cbac69`). Every store holds the
same schema, graph and catalog as the v0.8.0 set, written by a current
binary: a checkpoint, then a WAL tail (the generator dropped the database
without a final checkpoint).

- `parquet/` — Native directory, Parquet snapshot codec.
  Format markers: `manifest.json` `"format_version": 3`,
  `wal/*.log` segments starting with `MDBWAL01`, `.cypherlite.lock`
  (root role) and `wal/.cypherlite.lock` (wal role) marker files. Unlike
  the v0.8.0 set it also carries the current store layout: a
  `.cypherlite.writer` lease beside each lock marker (ADR-0136) and the
  `.cypherlite/schema/schema.cypher` mirror (ADR-0481).
- `json/` — Native directory, JSON snapshot codec.
  Format markers: `graph.json` `"value_encoding": 2`, `manifest.json`
  `"codec": "json"`, `MDBWAL01` WAL segments, the same lock, lease and
  schema-mirror files.
- `graph.cl` — single-file bundle (ADR-0074), Parquet snapshot codec.
  Format markers: virtual `manifest.json` `"format_version": 3` and
  `MDBWAL01` WAL segments inside the bundle; the host file starts with
  `MDBCLB01` (superblock `VERSION` 1).

The marker, lease and schema-mirror files keep their pre-rename
spellings (`.cypherlite.*`, `CYPHERLITE-LOCK-v1 root|wal` role bytes,
the `.cypherlite/` sidecar) as frozen fixture bytes; the golden tests'
copy adopts them at its first writable open
([ADR-0623](../../docs/adr/0623-engine-sidecar-dir-rename.md),
[ADR-0738](../../docs/adr/0738-ownership-marker-rename.md)).

Content (asserted by `relate/relate/tests/golden_stores.rs`, which
opens every committed set):

- Schema: the v0.8.0 set's five objects — range index `person_name`, vector
  index `person_embedding` (3 dimensions, cosine), fulltext index
  `person_bio`, uniqueness constraint `person_email_unique`, existence
  constraint `person_name_exists` — all on `:Person`.
- Databases: exactly the three fixed namespaces (ADR-0116 §1), with
  `neo4j`'s default language altered to `CYPHER 5` by the WAL tail's
  `PutDatabase` row. A v0.16.0 binary rejects `CREATE DATABASE` (51N27),
  so this set carries no theater rows.
- Graph: `:Person:Scientist` node `Ada` and `:Person` node `Charles`,
  joined by a `KNOWS` relationship with properties; the node properties
  cover the same kinds as v0.8.0 (string, integer, float, boolean, list,
  date, datetime with offset, duration, localtime, point, vector).
- WAL tail (12 records above the snapshot's `checkpoint_lsn` 8):
  `CreateNode`, `CreateRel`, `SetNodeProp`, `RemoveNodeProp`, `SetRelProp`,
  `AddLabels`, `RemoveLabels`, `DeleteNode`, `DeleteRel`, `PutDatabase`,
  plus `CreateIndex`/`DropIndex` and their `CatalogIndexDetail` for a
  scratch index.

### Regenerating (only for a new set, never in place)

Same recipe as v0.8.0 above, at tag `v0.16.0`, with the generator's
statement lists adjusted to what that tag accepts: the two
`CREATE DATABASE` rows leave `PRE_CHECKPOINT` and `WAL_TAIL` (ADR-0116 §1
turns them into 51N27 errors), and `ALTER DATABASE neo4j SET DEFAULT
LANGUAGE CYPHER 5` moves from `PRE_CHECKPOINT` into the tail, which keeps
`PutDatabase` tail coverage. The checkpoint then lands at `checkpoint_lsn`
8 and the restored graph, catalog and database rows match the v0.8.0 set.

## v1.5.0-checkpoint-only/

Written by Relate `v1.5.0`, one one-shot `CREATE
(:Item {i: 1})-[:NEXT]->(:Item {i: 2})` per store, closed cleanly — the
state a release leaves behind when a session ends: a checkpoint and a WAL
segment with no commits. Not a golden set (the golden tests do not open
it): it is the fixture for the legacy-store-untouched contract
([ADR-0854](../../docs/adr/0854-legacy-store-migrates-at-first-publishing-checkpoint.md)),
asserted by `relate/relate/tests/integration/legacy_store_untouched.rs`.

- `directory/` — Native directory, Parquet snapshot codec.
  Format markers: `manifest.json` `"format_version": 5`, one
  `wal/*.log` segment starting with `MDBWAL01`, and the current-spelling
  `.relate.lock` / `.relate.writer` markers.
- `store.rl` — single-file bundle (ADR-0074), the same graph and markers
  inside the bundle.

Like every set, never regenerated in place.


## v1.7.0/

Written by the **released** Relate `v1.7.0` CLI (format generation G2:
manifest `format_version` 9, or 10 with an ontology; `MDBWAL03`, `MDBWAL04`
once an ontology is pending; `value_encoding` 4 to 6), produced by
`scripts/golden_stores.py produce v1.7.0` — never built from source. The
producer downloads the release's CLI for the host platform with `gh release
download`, verifies the SSHSIG over `SHA256SUMS` against the pinned release
key (`distribution/release-signing-key.pub`, ADR-0115) and the binary's
checksum, then runs it. `GOLDEN.toml` records, per store, the producing
asset's SHA256, the SHA256 of every file, the format generation, what the
store holds, `relate info --json`, and the answers a fixed read-only query
set gave when the producing release read the store itself.
`python3 scripts/golden_stores.py verify testdata/stores/v1.7.0` recomputes
the hashes. Like every set it is never regenerated in place.

Every graph store holds the same content as the v0.16.0 set (five schema
objects on `:Person`, Ada and Charles with a `KNOWS` relationship, one
surviving `:Tail` node, `neo4j`'s default language altered), so one query
set answers all of them.

- `parquet/`, `json/`, `bundle.rl` — clean close: the whole graph is in the
  checkpoint.
- `tail-full/`, `tail-json/`, `tail-bundle.rl` — the base is checkpointed and
  the 14-statement tail (every WAL record kind) is left in the WAL: the
  producer SIGKILLs a CLI that is running a long statement after the last
  tail commit, so no close checkpoint runs.
- `tail-everysecond/`, `tail-snapshot/` — the same kill with a two-statement
  tail under `--durability-mode everysecond` and `snapshot`. All three modes
  leave the same WAL tail after a process kill (the OS keeps the written
  pages); the modes differ in when bytes are fsynced, not in the format.
- `markdown/` — a markdown vault with two `:Tail` nodes (no schema
  statements: a vault names every node and carries no index catalog).
- `ontology/`, `ontology-tail/` — a stored ontology document
  (`RELATE_PREVIEW=ontology`); the tail store leaves the pending
  `db.ontology.set` and one node in an `MDBWAL04` segment.

Opened by `relate/relate/tests/integration/golden_release_stores.rs` (plan
2.10 leg A): hashes against `GOLDEN.toml`, a read-only open that changes no
byte, a writable open that commits nothing (byte-identical for the clean
stores; a tail store publishes its tail at close, as the producing release
does too), and a first commit that migrates the store and reopens, all
against the recorded answers.

## v1.7.0-json-markers/

Two JSON directories written by the same released `v1.7.0` CLI
(`scripts/golden_stores.py produce v1.7.0 --set json-markers`) for the
`value_encoding` markers the `v1.7.0` set does not carry: `json-ontology/`
holds a stored ontology document (`value_encoding` 5, `RELATE_PREVIEW=
ontology`) and `json-uuid/` a node with a uuid property (`value_encoding`
6). The JSON codec stamps the marker by content, so the default set's JSON
stores, which hold neither, carry 4. Opened by the same leg-A test through
`GOLDEN_RECORDED_SETS`; never regenerated in place.

## Adding a golden set for a new format generation

A change that makes the engine write a new format marker (a manifest
`format_version`, a WAL magic, a `value_encoding`, new fields a loader must
read) is a new generation. The leg-A test `a_commit_migrates_a_release_store_...`
fails with "format changed" when a publishing checkpoint stops writing the
manifest format the committed sets record. To clear it:

1. Land the change; keep the old sets and their recorded answers as they
   are (the old generation must still open and migrate).
2. After a release writes the new format, run
   `python3 scripts/golden_stores.py produce <version>` and commit the new
   `testdata/stores/<version>/` set with its `GOLDEN.toml` (ADR-0974), and
   add it to `GOLDEN_RECORDED_SETS` in `relate-test-support` (the one
   inventory the leg-A gate reads).
3. Update the expected manifest format in the leg-A test with that change.
4. The coverage test (`relate-storage`, `version/golden_coverage.rs`, ADR-0974
   decision 5) fails until a committed set carries every marker the
   registry writes: a marker no release has written yet goes in its
   `PENDING` list, and leaves it when the set that carries it lands.

Never regenerate a committed set in place.

## v1.5.0-checkpoint-only record

`GOLDEN-v1.5.0-checkpoint-only.toml` sits beside the set (the set itself is
never modified) in the same record format, with the answers recorded by the
released v1.5.0 CLI, read-only, on a copy; the same leg-A test opens it.
