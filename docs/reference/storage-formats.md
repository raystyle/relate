# Storage Formats Reference

Relate keeps committed state in one of four durable forms. All four share
the same engine — an in-memory graph with a write-ahead log for crash
recovery; the form only decides what a checkpoint writes to disk
([ADR-0050](../adr/0050-snapshot-codecs.md)). Every form opens with the same
`--database PATH` (or `relate::Database`); the path's shape and the
store's recorded codec pick the form.

| Form | Path shape | Best for | On disk |
| --- | --- | --- | --- |
| **Parquet** (default) | directory | machine-efficient storage: columnar shards, compact, fast bulk reload | `manifest.json`, `nodes/*.parquet`, `relationships/*.parquet` |
| **JSON** | directory | human-readable snapshots with no build feature required | `manifest.json`, `graph.json` |
| **Markdown vault** | directory (the vault) | human-authorable knowledge bases — OKF notes, Obsidian vaults, git-diffable text | `Label/name.md` files + regenerated `index.md`/`log.md` views + `.relate/` engine sidecar |
| **`.rl` bundle** | any path ending in `.rl` (legacy `.cl` still opens) | single-file stores: copy, attach, archive | one file (a zip of the store) |

## Choosing

- **Parquet** — the default. Id-window checkpoint shards keep rewrites
  small; the wide-column layout promotes uniform scalar and fixed-size vector
  property keys to typed Arrow/Parquet columns (`FixedSizeList` for vectors,
  [ADR-0818](../adr/0818-promoted-vector-parquet-columns.md)), keeping stores
  compact and fast to reload and directly readable by external Parquet tools.
  Requires the `parquet` Cargo feature (the `full` CLI bundle).
- **JSON** — every committed value in one readable `graph.json`. The same
  directory layout, no feature flag: the fallback default in `agent` and
  `minimal` builds.
- **Markdown vault** — the store *is* a folder of plain markdown notes
  ([ADR-0406](../adr/0406-markdown-vault-snapshot-codec.md)). Each node is a
  file (`Person/Ada.md`): YAML frontmatter for properties, the file body for
  text, `[[wikilinks]]` for relationships. Open it in Obsidian (or any OKF
  tool), edit notes by hand while the database is closed, and the next open
  picks the edits up; `index.md` and `log.md` views are regenerated at every
  checkpoint. Machine state (WAL, manifest, journal) hides under
  `.relate/`. Which properties render as the body — the first one
  bare, the rest as `## <property>` sections — is configured per label
  with `--markdown-body-properties`
  ([ADR-0460](../adr/0460-markdown-body-properties.md)); unconfigured,
  the body is the single `body` property. See the
  [Obsidian vault guide](../guides/obsidian-vault.md).
- **`.rl` bundle** — the whole store compressed into one file
  ([ADR-0074](../adr/0074-single-file-bundle-vfs.md)). Any path ending in
  `.rl` opens as a bundle; clone into one to ship a self-contained database.
  A bundle admits **one process at a time** — a read-only open beside a
  live writer fails `storage locked` — whereas a directory store admits one
  writer plus any number of read-only readers
  ([ADR-0136](../adr/0136-read-only-open.md)); choose a directory store
  when a reader must run beside a long-lived writer.
  `.rl` is the extension Relate writes, and `.cl` bundles from v0.16 and
  earlier stay accepted as the legacy extension
  ([ADR-0517 §5](../adr/0517-rename-to-relate.md)).

## Selecting a form

```
# an empty directory becomes that codec's store
relate --snapshot-format markdown --database ./my-vault "CREATE (:Person {name:'Ada'})"

# environment variable, same choice
RELATE_SNAPSHOT_FORMAT=markdown relate --database ./my-vault "RETURN 1"

# an existing directory keeps the codec it was created with; a mismatched
# --snapshot-format is an error

# copy a database into another form
relate clone --to-snapshot-format markdown ./friends ./friends-vault
```

`--snapshot-format` (or `RELATE_SNAPSHOT_FORMAT`) selects the codec for
an **empty** directory (or first-time writable bootstrap of a markdown
vault); existing bootstrapped stores keep their recorded codec. For
read-only (`--read-only` / `--read-only=snapshot`) and ephemeral
(`--load`) opens, an unbootstrapped markdown vault auto-detects from
`.md` files or a committed ontology and loads directly into memory with
zero disk mutations, and explicit `--snapshot-format markdown` opens any
existing unbootstrapped directory
([ADR-0807](../adr/0807-read-only-unbootstrapped-markdown-vault-load.md)).
`clone --to-snapshot-format json|parquet|markdown` transcodes into a fresh
copy — the source is never written. `:memory:` keeps its in-process form
either way.

One codec per directory: mixing forms' files is an error, as is opening a
directory whose files name a different codec than requested.

## On-disk names

The rename changes names, not stored bytes. A store's marker files
are `.relate.lock` and `.relate.writer` with `RELATE-LOCK-v1 root|wal`
role bytes ([ADR-0738](../adr/0738-ownership-marker-rename.md)): a
writable open adopts a store still carrying the pre-rename
`.cypherlite.*` spellings in place — one rename per file, the typed
roles retyped, both spellings present refused with the hand repair,
and a read-only open of an un-adopted store refused naming the one
writable open that adopts it. The markdown vault's `.relate/` sidecar
(with its `.relate/schema/` mirror) follows the same adoption shape
([ADR-0623](../adr/0623-engine-sidecar-dir-rename.md)), and the
`MDBWAL01` / `MDBWAL02` / `MDBCLB01` magics keep their exact spelling
and bytes (`MDBWAL03` / `MDBWAL04` join them as the segment magics newer
builds write), so every store written by v0.8.0 through v0.16.x opens
unchanged ([ADR-0517 §4](../adr/0517-rename-to-relate.md)). The magics
deliberately carry the pre-rename vocabulary as frozen compatibility
markers.
