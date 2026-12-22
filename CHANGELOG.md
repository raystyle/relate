# Changelog

All notable changes to Relate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.7.0] — 2026-12-15

### Added

- Markdown vaults' `relate.yaml` gains `markdown.exclude`: a list of
  vault-root-relative glob patterns (`*` within a segment, `?` one
  character, a whole `**` segment zero or more; a pattern matching a
  path or any ancestor directory excludes the subtree) keeping
  untrusted raw drops — clipped articles, templates, exports — out of
  the vault walk. Excluded paths are never parsed (a
  malformed-frontmatter drop no longer refuses the open), guarded,
  journaled, rendered into, pruned or counted; the checkpoint refuses
  a plan that would write into one; and `SHOW SETTINGS` reports the
  resolved list as `relate.markdown.exclude` (a JSON array, one row
  while non-empty) on the markdown store that declared it.
- GQL `VALUE` definitions (`VALUE x = <expr> [, ...]`) at the head of statement
  blocks and nested procedure specifications behind the `gql-value` preview flag
  (`RELATE_PREVIEW=gql-value`, `--preview gql-value`, `OpenOptions.preview`, or
  `relate.yaml`), exposing query-scoped constant bindings across `WITH`, `NEXT`,
  `UNION`, `WHEN`, and aggregations without grouping or `RETURN *` expansion
  (ADR-0811).
- `Database::open_bundle_bytes(bytes, opts)` opens the store a `.rl`
  bundle's bytes carry as an ephemeral read-only view (ADR-0835): no host
  file, no lock, no filesystem touch — the snapshot loads, any in-bundle
  WAL past the checkpoint replays, writes are refused exactly like a
  read-only open, and the bytes are released once the load completes.
- `Database::clone_from_bytes(bytes, dest, opts)` clones those bytes into
  a new store with `Database::clone`'s exact destination contract
  (suffix-inferred format, exclusive create, kept or transcoded codec,
  failure cleanup).
- Python: `relate.Database.open_bytes(data)` opens the store a `.rl`
  bundle's bytes carry as an ephemeral read-only view (ADR-0835) —
  `bytes`/`bytearray`, no host file, no lock, no filesystem touch; the
  in-bundle WAL replays, writes refuse exactly like a read-only open,
  and `reset()` raises `NotSupportedError` because the bytes are
  released once the store is loaded. A malformed bundle raises the
  engine's storage error, never an empty database.
- Python: `relate.Database.clone_from_bytes(data, dest,
  to_snapshot_format=None)` clones those bytes into a new store
  (exclusive create, suffix-inferred format, kept or transcoded codec),
  opened writable afterwards with `relate.connect(dest)`.
- `relate_database_open_bytes(ptr, len, out, error_json)` on the C ABI
  (ADR-0835): the store a `.rl` bundle's bytes carry, opened as a
  read-only view — no host file, no lock, no filesystem touch on the
  source side; writes and checkpoints fail with the engine's read-only refusal
  (kind `WriteOnReadOnlyAccessDatabase`).
- `relate_database_clone_from_bytes(ptr, len, dest, error_json)`: the
  same bytes published into a new writable store at `dest`
  (suffix-inferred format, exclusive create, failure cleanup).
- `relate.OpenBytes(bundle)` in the Go client opens the store a `.rl`
  bundle's bytes carry as an ephemeral read-only view (ADR-0835): no
  host file, no lock, no filesystem touch — the snapshot loads, any
  in-bundle WAL past the checkpoint replays, writes and checkpoints are
  refused exactly like a read-only open, and the bytes are the caller's
  again once the open returns.
- `relate.CloneFromBytes(bundle, dest)` publishes the same bytes into a
  new writable store at `dest` (suffix-inferred format, exclusive
  create, failure cleanup; a refused source never creates the
  destination).
- `Database.openBytes(byte[] bundle)` on the Java client (ADR-0835): the
  store a `.rl` bundle's bytes carry, opened as a read-only view — no
  host file, no lock, no filesystem touch on the source side; writes and
  checkpoints fail with the engine's read-only refusal (kind
  `WriteOnReadOnlyAccessDatabase`).
- `Database.cloneFromBytes(byte[] bundle, String dest)`: the same bytes
  published into a new writable store at `dest` (suffix-inferred format,
  exclusive create, failure cleanup; a refused source never creates the
  destination).
- `Database.openBytes(bytes)` on the JavaScript client (ADR-0835): the
  store a `.rl` bundle's bytes carry — a `Uint8Array`, a `Buffer` is one —
  opened as an ephemeral read-only view with no host file, no lock and no
  filesystem touch on the source side; writes and checkpoints fail
  with the engine's read-only refusal (kind `WriteOnReadOnlyAccessDatabase`).
- `Database.cloneFromBytes(bytes, dest)`: the same bytes published into a
  new writable store at `dest` (suffix-inferred format, exclusive create,
  failure cleanup) — returns no handle; `Database.open(dest)` afterwards.
- `Database(bundleBytes:)` in the Swift client (ADR-0835), taking `Data`
  or `[UInt8]`: the exact contents of a `.rl` bundle — a downloaded file,
  an attachment, an in-process buffer — opened as a read-only view with
  no host file, no lock and no filesystem touch on the source side. The
  in-bundle WAL replays, writes and checkpoints refuse like a read-only
  path open, and malformed bytes are a typed error, never an empty
  database.
- `Database.clone(bundleBytes:to:)`: the same bytes published as a new
  writable store at `path` (suffix-inferred format, exclusive create,
  failure cleanup; a refused source never creates the destination).
- `RelateDatabase.OpenBytes(bytes)` on the .NET client (ADR-0835): the
  store a `.rl` bundle's bytes carry, opened as a read-only view — no
  host file, no lock, no filesystem touch on the source side; writes and
  checkpoints fail like a read-only open. Accepts `ReadOnlySpan<byte>` and
  `byte[]` forms (`ReadOnlyMemory<byte>` on the async twins).
- `RelateDatabase.CloneFromBytes(bytes, destination)`: the same bytes
  published into a new writable store (suffix-inferred format, exclusive
  create, failure cleanup); open the destination with `Open`.
- WASM: `RelateDb.openBundle(bytes)` opens a `.rl` bundle's bytes as an
  ephemeral read-only view (ADR-0836) — the host owns the `fetch()`, the
  engine parses the container in memory with no OPFS pool; writes and
  `reset` refuse with the read-only refusal, and commits past the
  bundle's last checkpoint replay.
- WASM: `await RelateDb.cloneBundle(bytes, "opfs://name")` clones the
  bytes into a writable OPFS store and returns its handle, opened in the
  codec the clone published; the destination pool must be empty (the
  exclusive create), and a failed publish or open empties it back.
- Rust: `Database::clone_from_bytes_into_vfs(bytes, dest, opts)` is the
  clone-from-bytes grammar with a caller-supplied `Vfs` destination, and
  `Database::open_bundle_bytes` now compiles on wasm32 (ADR-0836). A
  wasm32 build decodes bundles whose checkpoint is JSON or Markdown, or
  none yet; a Parquet-checkpoint bundle refuses with a browser-specific
  hint naming the fix — `parquet snapshot codec is not compiled into
  this build (the browser (wasm32) build reads JSON or Markdown
  checkpoints only — republish the bundle with \`relate clone
  --to-snapshot-format json SOURCE DEST.rl\`)` — where the native
  no-parquet build keeps its `enable the "parquet" feature` text.
- A statement rejected at a source position (the static expression checks)
  now reports where: the CLI, Bolt and HTTP messages end with the Neo4j
  `(line L, column C (offset: O))` suffix, the CLI adds the source line and a
  caret, and the position is structured data — `line`, `column`, `offset` in
  the CLI envelope, a `position` entry in Bolt and HTTP failures, the C ABI
  error shape, Python exceptions and the wasm envelope.
- `apoc.meta.schema()` — the APOC meta-schema map Neo4j's MCP server
  (`mcp-neo4j-cypher`) reads for `get_neo4j_schema`: one map keyed by
  label and relationship type with exact counts, inferred property types
  and the catalog's index/constraint flags (ADR-0846). The `config` map
  is accepted and ignored.
- The Go, Java, JavaScript, .NET and Swift clients expose where the engine
  located a statement error: `Position` (`Line`, `Column`, `Offset`) on the
  Go `*relate.Error`, `getPosition()` on the Java `RelateException`,
  `error.position` in JavaScript, `Position` on the .NET `RelateException`
  and `position` on the Swift `EngineError` — `nil`/`null` when the error has
  no source position.
- `vector(list, dimensions)` constructs a vector with the coordinate type
  omitted; the vector is stored at the default FLOAT16 kind and each
  coordinate rounds at ingest (ADR-0822). `vector(list, dimensions, type)`
  is unchanged.
- `relate import` reads zstd, gzip and lz4 compressed Parquet files, as well as snappy and uncompressed. Files written by polars (zstd by default) previously failed at the first read. The release binary grows by about 0.6 MB (ADR-0868).
- Preview `varlen-param-bounds` (`RELATE_PREVIEW`, `--preview`): a parameter may
  be a variable-length relationship bound — `MATCH (a)-[:R*1..$n]->(b)`, `*$n`,
  `*$lo..$hi`. Each bound resolves once per statement from the bound parameters
  and plans like the literal spelling. NULL, negative, non-integer and
  out-of-range values are typed errors, a bound above the traversal-depth limit
  fails like the equal literal, and such a statement is not plan-cached. Neo4j
  rejects every parameter-bound form, so this is an extension; off, the
  parameter keeps its floor refusal.
- The WebAssembly package gains `RelateDb.setCancelSignal(signal)`: a host
  thread that sets element `0` of a shared `Int32Array` ends the running
  statement with a `query cancelled` error, and the database stays usable, so
  a console's Stop control no longer has to terminate the worker. It needs a
  `SharedArrayBuffer` (a cross-origin-isolated page in a browser; Node, Deno
  and Bun need no headers), and the host clears the flag once the statement
  has settled.
- Hybrid search (`COMBINE (...) USING WRRF` in `SEARCH`, ADR-0379) is
  available again behind the `hybrid-search` preview opt-in
  (`RELATE_PREVIEW=hybrid-search`, `--preview hybrid-search`,
  `OpenOptions.preview`, or `relate.yaml`, ADR-0756). Without the opt-in,
  `COMBINE` fails closed naming `RELATE_PREVIEW=hybrid-search`.
- Reopened the `path-concatenation` preview flag (`RELATE_PREVIEW=path-concatenation`,
  `--preview path-concatenation`, `OpenOptions.preview`, or `relate.yaml`) for
  path concatenation (`p1 || p2`, ADR-0637, ADR-0756); mismatched boundary nodes
  now report GQLSTATUS `22G0Z` (`ArgumentError`).
- Reopened the `path-construction` preview scope (`RELATE_PREVIEW=path-construction`,
  `--preview path-construction`, or `relate.yaml`) for `PATH [node, rel, ..., node]`
  path value construction with settled arity, compile-time element typing, subscript
  disambiguation, and malformed-path runtime errors (ADR-0872).
- Reopened the `chronological-comparisons` preview flag
  (`RELATE_PREVIEW=chronological-comparisons`,
  `--preview chronological-comparisons`, `OpenOptions.preview`, or
  `relate.yaml`) for `IS [NOT] BEFORE | AFTER | SAME INSTANT | SAME REPRESENTATION`
  (ADR-0467, ADR-0756), excluding `Duration` from all four chronological
  comparison operators (`null` for `BEFORE`/`AFTER`, `false` for
  `SAME INSTANT`/`SAME REPRESENTATION`), and validating plain/`RANGE`
  `USING INDEX` hints and aggregation/`ORDER BY` usage.
- The GQL standard-deviation spellings `stddev_samp` and `stddev_pop` are
  part of the default dialect: aliases of `stDev` and `stDevP`, with the
  `DISTINCT`/`ALL` set quantifiers, callable with no preview opt-in and
  listed by `SHOW FUNCTIONS` as aggregating functions (ADR-0873).
- `coll.zip` and the `coll.hasAnyOf`, `coll.hasAllOf` and `coll.hasNoneOf`
  collection functions now run with no preview opt-in, and `SHOW FUNCTIONS`
  lists them with the catalogue text Neo4j 2026.11 reports (ADR-0881).
  `coll.zip` zips two or more lists, padding shorter ones with `null`; the
  three `coll.has*` functions test list membership with `null` as an unknown
  value.
- Folder codec extensions: a `kind: "codec"` extension package opens a
  folder of foreign files as a live, writable store.
  `relate -d DIR --snapshot-format FORMAT` (and
  `relate serve --snapshot-format FORMAT`) accepts any installed codec's
  `format` beside the built-in codec names; the codec picks the files it
  reads (hidden files only when its handshake asks for them), and each
  checkpoint writes back only the files whose bytes changed. The store's `.relate/` sidecar records the
  format, so the folder reopens, or serves, with that codec without the
  flag; an unknown format or an uninstalled recorded codec fails with
  exit 2. `extension install`, `list`, `remove` and `check` handle codec
  packages, and `check` runs the codec handshake. First-party codecs
  ship separately as installable packages.
- A store can name its folder codec in `relate.yaml`:
  `folder.codec: lines`, or `{name: lines, version: '^1.2', sha256: …}`
  to pin the package's version and executable. The store then opens
  with that installed codec and no flag, from the CLI and `serve`, the
  Python package and the C ABI with the clients that wrap it; a codec
  that is not installed, or an installed one outside the pin, refuses
  the open before the folder is touched. Only installed packages ever
  run, and a broken extension of another kind never blocks an open.
  A declared codec binds the store: an open asking for another one
  (`--snapshot-format`, `RELATE_SNAPSHOT_FORMAT`, or the snapshot codec
  option) refuses, naming both. `folder.codec` has one spelling —
  `markdown.codec` is refused — and the browser (WASM) build refuses a
  store that names a codec it does not have built in.
- A codec child runs isolated: in its package directory, with an
  allowlisted environment (`PATH`, `HOME`, locale and temp variables),
  as its own process group, and a codec that keeps crashing stops being
  restarted until the store is reopened. A package directory writable
  by its group or others, or an executable that resolves outside it, is
  refused before the codec starts, and the view file names a codec
  declares are checked at its handshake.
- A codec declares where it refuses: at `commit` (the default),
  `checkpoint`, or never (`total`). For a codec refusing at commit,
  every commit — autocommit, explicit transaction, each
  `IN TRANSACTIONS` or bulk batch — is checked by the codec before it
  reaches the WAL, against the writes pending since the last checkpoint
  and only the files the codec asks to read, so commit cost does not
  grow with the folder: an edit the codec cannot write back fails the
  statement with exit 6 (`folder codec 'F': unsupported: …`),
  nothing is written, and the store reopens as it was. A file the codec
  cannot read refuses the open (exit 1).
- `relate.yaml` gains a `folder:` section for the keys every folder
  store reads, markdown vaults included: `folder.ontology` and
  `folder.exclude`. `markdown.ontology` and `markdown.exclude` stay
  their aliases, and the two spellings declaring different values
  refuse the open.
- A folder store's committed ontology is found through
  `folder.ontology`, else the root `ontology.yaml` or `ontology.json`;
  more than one source refuses the open. The ontology is the store's
  graph type, checked against the loaded files at open, and is sent to
  a codec that asks for it.
- `folder.exclude` keeps paths out of every folder store's walk, not
  only a markdown vault's.
- A writable Python connection can run a statement or a transaction read-only: `execute(query, params, read_only=True)` and `begin(read_only=True)` refuse a write at admission with `OperationalError` (`kind == "AccessMode"`) and write nothing. Rust gains `Connection::with_read_only` and `begin_read_only`. Arming only narrows the connection's mode (ADR-0887).
- Filter-first vector search is visible in plans (ADR-0894): `EXPLAIN`
  marks an eligible filtered `SEARCH` with `filter-first: eligible` in the
  `MATCH` operator's details, and `PROFILE`'s vector-scan group carries
  `VectorScanFilterFirst` (plan wire) / `actual.vector_scan.filter_first`
  (`relate.plan/v1`) — `1` when the pre-filter served the run, `0` beside
  a nonzero `VectorScanValue` when it declined to score-first.
- The C ABI gains `relate_conn_set_access_mode` and `relate_conn_access_mode`: a sticky connection access mode. Under `RELATE_ACCESS_READ` a writable connection refuses every writing statement at admission with an error result `Neo.ClientError.Statement.AccessMode` (`42N02`); a read-only open's own refusal is never lifted (ADR-0887).
- Every language client gains a scoped read-only helper over the C ABI access mode: Go `Connection.ReadOnly`, Java `Connection.readOnly`, JavaScript `await conn.readOnly`, Swift `Connection.withReadOnly`, .NET `RelateConnection.ReadOnly`. A write inside the scope is refused at admission with `Neo.ClientError.Statement.AccessMode` (`42N02`) and the previous mode is restored afterwards (ADR-0887).
- The first-party `structured` folder codec
  (`extensions/relate-storage-codec-structured`, package
  `storage-codec-structured`): `relate -d DIR --snapshot-format structured`,
  or `relate -d DIR` on a folder whose `relate.yaml` declares
  `folder: {codec: structured}`, opens a folder of CSV files, line files (`.env`, `CODEOWNERS`) and JSON
  or YAML documents as a live, writable graph, mapped by the store
  ontology's own `extensions.data_source_tables` and
  `extensions.data_source_mappings` in the Ontology Graph Spec 2.0 shape:
  `identifying_properties` (or `identifying_columns`, read as the
  properties those columns map) key the nodes, and
  `from_node_identifier` / `to_node_identifier` join relationships as
  foreign-key cells or join-table rows. Writes go back as minimal edits —
  one cell, one appended or removed row — and untouched rows stay
  byte-identical. The codec refuses at commit: an edit the files cannot
  express (an unmapped label or property, two nodes with one key, a new
  row in a wildcard-glob table that names no `$file`) fails its own
  statement and nothing is written. Runnable example folders —
  three CSVs joined (`csv-people`), a CSV shop, `.env` + `CODEOWNERS`, npm
  workspaces, docker-compose and ontology documents as data — ship under
  the crate's `examples/`.
- `COMBINE` shows what each source did (ADR-0897): `EXPLAIN` marks every
  vector source the filter-first gate accepts `(filter-first: eligible)`
  inside the `COMBINE (…)` details, and `PROFILE` carries one record per
  source — `CombineSources` (plan wire) / `actual.combine.sources`
  (`relate.plan/v1`) with its path, kind, index, candidates fetched and the
  scan facts of its kind — beside the fused set's size and workspace charge.
  A fulltext scan reports its postings read, documents scored and corpus
  warm or built (`FulltextScan*` / `actual.fulltext_scan`).
- A connection hands out a cancel handle that ends its running statement from another thread: `Connection::cancel_handle()` in Rust and `relate_conn_cancel_handle`, `relate_cancel_handle_cancel` and `relate_cancel_handle_free` in the C ABI. A cancel ends the statement with the ordinary cancellation error, does nothing between statements, never waits for the connection, and a handle may outlive its connection (ADR-0906, REL8-195).
- Ontology Graph Spec 2.0.0 tool catalog (`OntologyToolCatalog`,
  `Database::ontology_tool_catalog()`, `Database::ontology_revision()`) with
  set-time validation and `WARNING`/`SCHEMA` query notifications on
  `db.ontology.set` (ADR-0912): reserved built-in MCP tool names are rejected
  before commit, while invalid tool Cypher, mutating `CANONICAL_READ_QUERY`
  tools, parameter mismatches, name collisions, and sanitized/truncated names
  emit query notifications without rejecting valid spec documents.
- MCP `get_ontology` tool (`format`: `"yaml"` default or `"json"`, returning
  `null` when unset) under the `ontology` preview opt-in, plus a separate
  `ontology-tools` preview opt-in (`PreviewFeature::OntologyTools`) gating
  `--tools off|list|search` on `relate serve --mcp` (ADR-0912): `list`
  (default when `ontology-tools` is enabled) projects Ontology Graph Spec
  2.0.0 tools directly into `tools/list` and `tools/call` with stdio
  `notifications/tools/list_changed`, and `search` exposes progressive
  discovery via `search_tools`, `run_read_tool`, and `run_write_tool`,
  enforcing strict parameter validation and read/write safety gates across
  stdio and streamable HTTP.
- The Go and Java clients can end a running statement from another goroutine or thread: Go gains `Connection.Cancel`, `QueryContext` and `QueryParamsContext` (a cancelled context ends the statement), and Java gains `Connection.cancel()`. A cancel between statements does nothing (ADR-0906, REL8-195).
- The JavaScript and Python clients can end a running statement from another thread: JavaScript gains `Connection.cancel()` (ends the statement a `queryAsync` is running), and Python gains `Connection.cancel()`, the one connection method callable off the opening thread. A cancel between statements does nothing (ADR-0906, REL8-195).
- The .NET client can end a running statement: `RelateConnection.Cancel()` from another thread, and a `CancellationToken` passed to `QueryAsync` or `ClassifyAsync` now stops a statement that is already running (it surfaces as an `OperationCanceledException` carrying the engine's cancellation error), where before it applied only until the statement started (ADR-0906, REL8-195).
- The Swift client can end a running statement from another thread: `Connection.canceller` is a `Sendable` `ConnectionCanceller` whose `cancel()` stops the running statement with the engine's cancellation error and does nothing between statements. The new C symbols need the XCFramework rebuilt (ADR-0906, REL8-195).
- `relate::split_executable_statements` splits a script into the statements `run_script_wire` runs, so an embedder can run them one by one and report which statement failed.
- `relate::store_info_uri` and `store_info`, with `StoreInfo`, `StoreLayout`, `StoreSnapshot` and `Manifest`, are re-exported from the `relate` crate: the cold read behind `relate info` (what a store holds, without opening it) no longer needs a direct `relate-storage` dependency pinned to the facade's version.
- `db.stats.retrieve('GRAPH COUNTS')` now serves the live entity counts the engine already maintains: `data.nodes` and `data.relationships` join the payload (one bare `{count}` total entry, then one entry per label / relationship type carrying live entities, name-ordered). Node counts by label and relationship counts by type are one call now, instead of one count query per label/type.
- Each entry in a plan node's `warnings` list now carries a `severity` (`INFORMATION` or `WARNING`), the same severity the statement's matching notification reports, so the plan and the notifications no longer look like they disagree. The text plan table is unchanged.
- `OpenOptions::create` (Rust), `relate_database_open_with_create` (C
  ABI) and `connect(..., create=...)` (Python) decide whether a writable
  open may create the store it names and whether it may adopt one that
  is already there: `MustExist` never creates — a missing store fails
  with the typed `StoreNotFound` refusal instead of an empty store
  minted by the read — and `MustNotExist` creates only, atomically, so
  of concurrent first opens exactly one wins (ADR-0890).
- Safe mode now refuses an unfiltered whole-store `MATCH (n)` (no label, property or `WHERE`) that directly feeds a `DELETE`, `DETACH DELETE`, `SET` or `REMOVE` of `n`, as a `SafeModeViolation` semantic error. `MATCH (n:Label) DETACH DELETE n` and `MATCH (n) WHERE … DELETE n` still run, and safe mode stays opt-in.
- The Cypher 25 chronological comparison operators `IS [NOT] BEFORE`,
  `IS AFTER`, `IS SAME INSTANT` and `IS SAME REPRESENTATION` are part of
  the default dialect: they run with no preview opt-in, in the binary form
  and the simple-`CASE` `WHEN IS …` form, comparing same-family temporal
  instants by instant or representation — mixed families, non-temporals
  and `Duration` answer `null` for `BEFORE`/`AFTER` and `false` for the
  `SAME` forms, inverted by `NOT` (ADR-0922).
- `relate::query_result_wire_rows(&QueryResult)` returns a result's rows as
  the named wire rows the envelope carries, so a host builds them without
  re-spelling the positional-to-named chain. The envelope's rows are
  unchanged.
- Full-text queries (`SEARCH ... FULLTEXT INDEX`,
  `db.index.fulltext.queryNodes`, and `db.index.fulltext.queryRelationships`)
  now support Lucene grouping parentheses (`(a OR b) AND c`, `NOT (a OR b)`,
  `(a OR b)^2`), field groups (`title:(a OR b)`), and `+`/`-`/`!` clause
  modifiers (`+alpha -beta`, `+(a OR b) !c`) evaluated through the single
  streaming posting-list merge (ADR-0927). Ranges (`[a TO b]`, `{a TO b}`),
  regular expressions (`/re/`), and phrase slop (`"a b"~N`) remain syntax
  errors.

### Changed

- FLOAT16/BFLOAT16 vector search — the default stored vector kind — now
  rescores its exact result window in place, about 3x faster per row than the
  previous per-coordinate decode, with unchanged scores and results.
- `relate import`: the vector header's `coordinateType` is optional. Omitted,
  the vector is stored as FLOAT16 — two bytes per coordinate, each coordinate
  rounded to the nearest binary16 — and a non-finite or out-of-range coordinate
  is a rejected row; declare `byte`, `short`, `int`, `long`, `float` or
  `double` for exact storage as before (ADR-0821). An integer coordinate the
  f64 form cannot denote exactly (an `i64` past 2^53) is now a rejected row
  under a float `coordinateType`, never stored rounded. The Arrow reader's legacy
  unkinded `vector-v1` marker now stores its float child under the same
  default (ADR-0772).
- The `system_ontologies` namespace, previously visible only under the
  `ontology` preview opt-in, is now hidden with or without it (ADR-0830):
  `SHOW DATABASES` lists `neo4j` and `system`, and the name resolves like
  any unknown database. The `ontology` opt-in now gates only the
  `db.ontology.*` procedures, which are unchanged. The preview-only
  `system_ontologies` constants in the Go, Java, Swift and JS clients are
  removed with it.
- FLOAT16 exact vector search and companion rescore are ~1.5x faster: the
  score kernel now widens coordinates eight at a time with the hardware
  binary16→binary32 conversion (NEON on aarch64, F16C on x86-64) instead of
  a scalar decode that does not vectorize. Scores and rankings are unchanged
  (bit-identical); the FLOAT16-vs-FLOAT32 exact-scan penalty drops from
  ~1.8x/~3.9x to ~1.2x/~1.1x (cosine/euclid).
- The first full-text `SEARCH` or `db.index.fulltext.query*` call after
  opening a store builds its corpus in parallel chunks with batched
  property reads (ADR-0832): ~3.2× faster at 300,000 indexed nodes
  (207 ms → 65 ms in a fresh process), scaling with core count.
  Warm-statement full-text costs are unchanged.
- FLOAT16 vector search is now faster than FLOAT32 on the exact scan: the
  bulk scan accumulates in 32-bit floats, and on ARM CPUs with FEAT_FHM a
  FLOAT16 cosine query uses the widening multiply-accumulate. Scores still
  round to `f32` and are within a bounded error of the exactly computed
  value; the default binary-companion rerank still returns exact scores.
  FLOAT32 euclidean scans also improve.
- Nested bodies (`CALL {}`, `COLLECT {}`, `EXISTS {}`, `COUNT {}`, and so local
  functions and procedures) no longer build or copy a VALUE-definition scope on
  every pass when no VALUE definitions exist: the body borrows its imports
  instead, recovering most of a ~10% per-call slowdown that arrived with GQL
  VALUE definitions.
- `FOREACH (x IN list | SET …)` now scales linearly with the list length
  instead of quadratically: a 20k-element `FOREACH … SET` drops from
  about 1.1 s to about 0.2 s, on par with the `UNWIND … SET` spelling.
- `db.create.setNodeVectorProperty` and
  `db.create.setRelationshipVectorProperty` store a `VECTOR` of the default
  FLOAT16 kind instead of a `LIST<FLOAT>` property, so the neo4j-graphrag
  writer's embeddings cost two bytes per coordinate; `valueType` reports
  `VECTOR`, list indexing on the property rejects, and a plain
  `SET`/`CREATE` list write still stores a list (ADR-0822).
- A comma-separated `MATCH` whose bare node part is reused by a
  relationship part (`MATCH (f:Person), (f)-[:FOLLOWS]->(p:Person)`) now
  plans as the single relationship pattern it means, so the aggregate path
  fold answers it like the one-pattern spelling instead of the walker
  emitting every binding into the aggregate (about 2x faster on a
  200k-edge graph, far more on a 2.4M-edge one).
- The tz database's single-word names (`Japan`, `CET`, `Iran`, `Cuba`) are
  now named zones like `Europe/Berlin`: a zoned value keeps the name
  through Bolt (DateTimeZoneId), the C ABI, the Python and push surfaces
  and checkpoints, renders it in brackets (`+09:00[Japan]`), answers it
  as `.timezone`, and compares by it. `EST`, `MST` and `HST`, which Neo4j
  refuses as regions, are now refused with the unknown-timezone error
  instead of resolving (ADR-0856).
- `MATCH (n:L) WHERE … RETURN … ORDER BY n.p [DESC] LIMIT k` over a property
  with a range index now reads the index in key order and stops once the
  window is full, instead of scanning the whole label. It applies when the
  `WHERE` rejects a null `n.p` (a comparison, `IS NOT NULL`, `STARTS WITH`,
  an `AND`, or an `OR` whose every arm does) and the index's keys are all
  integers or all strings; every other shape keeps the label scan and the
  same answers.
- The GQL `SIMPLE` path mode (`MATCH SIMPLE (a)-->+(b)`) now requires the
  `simple-path-mode` preview flag (`RELATE_PREVIEW=simple-path-mode`,
  `--preview simple-path-mode`, `OpenOptions.preview`, or `relate.yaml`);
  without it the statement fails with the preview error, matching Neo4j,
  which rejects the mode. `WALK`, `TRAIL` and `ACYCLIC` are unchanged
  (ADR-0857).
- Non-finite floats now render as `Infinity` and `-Infinity` (JSON strings
  `"Infinity"` and `"-Infinity"`) instead of `Inf` and `-Inf` across
  `CypherValue::Display`, canonical JSON wire output, and all CLI output
  modes, matching `toString()` and HTTP Query API v2 (ADR-0858).
- A writable open of a store written by an older release no longer rewrites
  it when the session commits nothing: the upgrade to the current format
  now happens at the first checkpoint that publishes, so a read through a
  writable open (a CLI query without `--read-only`) leaves the file
  byte-identical and still readable by the release that wrote it. The first
  commit moves the write-ahead log onto a segment magic older releases
  refuse, so an older release never replays records it cannot read.
  `--read-only` / `read_only=True` never changed the store and still don't
  (ADR-0854).
- `relate serve --help` and `relate agent-context serve` now say that the
  official Java and Python drivers reject a Bolt server agent not starting with
  `Neo4j/` (the default is `Relate/<version>`), and `agent-context serve`
  lists a `--bolt 7687 --bolt-identity Neo4j/5.26.0` example.
- Semantic errors about patterns, clauses and their items now carry the same
  `(line, column (offset))` position as expression errors, on every surface
  that exposes one: a redeclared variable, a `CREATE` relationship with no
  type, direction or a variable length, a misplaced `RETURN`, a
  `UNION` column mismatch, a bad `SET` source, an unfulfillable index hint and
  the `SHOW` composition rules among them. A position is the one Neo4j
  prints for the same statement. Position-anchoring of expression errors
  moved to the operator token for infix, postfix and property expressions
  (`1 + 2 AND true` now points at the `+`), as Neo4j does.
- `PROFILE` leaves an operator's `Rows` empty when the engine did not count
  them, instead of reporting the folded row (1) as a count. The multi-source
  reachability fold (`count(DISTINCT ..)` over a variable-length pattern) and
  the boolean existence probe (`count(DISTINCT x) > 0`) cannot know the rows
  their `MATCH` matched, so the table shows `-`, the plan document's
  `actual.rows` is `null`, the Neo4j-shaped `records` field is omitted, and no
  `EstimationMiss` is raised against a measurement that does not exist. Time,
  store reads and memory of the operator stay measured. In the Rust API
  `ClauseMetrics::rows` is now an `Option<u64>`, and the Go, Java, Swift and
  JavaScript plan types and the Python plan document represent it as absent
  (ADR-0866).
- The accepted Ontology Graph Spec version rises to 2.0.0 (from 1.2.0):
  documents stamped with the 2.0.0 canonical URI are now accepted by
  `db.ontology.set` and the vault's committed ontology file, the
  `ontology.supported.version` capability row reads `2.0.0`, and every
  extension envelope (document, node, relationship) accepts a `tools`
  map of declared tool entries while data-source mappings identify by
  properties or columns, with relationship endpoints identified by
  column mappings. One member is **removed** by 2.0.0: the property
  display `name` — a document still carrying it is refused by the Rust
  facade's direct set (`Database::commit_ontology_set`, the structural
  gate), while `db.ontology.set` accepts it and drops the member (the
  codec's decode): the stored form never carries property `name`s, and
  a property's database name is its id — the apply skip report's
  property name cell now always carries the id. Older released versions (1.0.0, 1.1.0, 1.2.0) remain
  accepted and re-stamped. Delivered by the `ontology-graph-spec`
  2.0.0 bump under ADR-0874.
- The Parquet checkpoint decides a kind's promoted columns once per
  checkpoint from exact per-key property counts (ADR-0864) instead of decoding
  every row of every file for its schema, so the schema pass leaves the
  checkpoint's critical path: a `pokec:medium` checkpoint takes 278 ms instead
  of 493 ms and a fraud-0.5 checkpoint 298 ms instead of 405 ms, both below
  the rkyv codec on the same machine, with identical stored bytes on those
  graphs. Every file of a kind takes the same columns, and a key the store
  already promotes keeps its column down to a quarter of the rows (a new key
  needs half), so a key near the boundary no longer flips between files. The
  importer reports the same counts, so an import checkpoint still skips the
  walk. Stores written before this change open unchanged; the column cap
  stays 32 (ADR-0864).
- The Parquet checkpoint's promoted-column cap is derived from the size of
  the entity kind instead of fixed at 32 (ADR-0864): about 131 columns for
  nodes (129 for relationships) once a kind passes 250,000 rows, up to 512 for
  a small one, so a property-rich small store keeps all its dense keys as
  columns instead of leaving all but 32 in the residual column. The file
  planner sizes each file's row bound from the columns the checkpoint
  decided. A part with more than 32 promoted columns is refused with a clean
  error by an older binary; the reader now accepts up to 512.
- Exact vector search over a large index scans on all configured query
  threads (`RELATE_QUERY_THREADS`, default: every core) instead of one.
  Results are unchanged — same ids, same scores, same ordering — and small
  populations stay on the serial scan.
- A markdown vault note that carries a body property both as a
  frontmatter key and as a body section still refuses to open, but the
  error now names both carriers and the key to remove (an empty body
  property is kept in frontmatter as `name: ""`, so filling its section
  in by hand needs that key deleted). The vault guide says the same.
- A week-date string whose day of week is outside 1..7 (`date('2026W010')`,
  `date('2026-W01-8')`, and the localdatetime/datetime spellings) is now a
  `SyntaxError`, as the reference engine classes it, where it was an
  `ArgumentError`. The map constructor's `dayOfWeek` rejection is unchanged.
  A week-date string read per row (a property or parameter) is a type
  error with the same text.
- The `coll-zip` preview feature no longer exists. A `RELATE_PREVIEW` value,
  `--preview` flag or `relate.yaml` `preview:` entry that names it now fails
  the open as an unknown feature; remove the name.
- `relate extension check --help` and the extension docs no longer call
  the check "safe before installing": the check starts the package's own
  executable (the `spawn` to `tools/list` stages) as the calling user,
  with no sandbox, so they now say to check only a package you would
  run. The check still opens no store, fetches nothing and runs no
  tool; its behaviour is unchanged.
- Markdown vaults are read and written by the built-in markdown folder
  codec, through the same host as installed codecs. Existing vaults open,
  replay and checkpoint unchanged; their sidecar keeps its keys and is
  rewritten in the new form at the next checkpoint. A vault's
  `relate.yaml` and committed ontology are now guarded like its notes:
  editing either while uncheckpointed writes are pending refuses the
  open. Markdown refusals read `folder codec 'markdown': malformed: …`
  (a note it cannot read, exit 1) or `… unsupported: …` (a graph it
  cannot write, exit 6). A checkpoint refused for a missing label, a
  missing or colliding key, or a reserved file name now exits 6
  (`validation_error`) instead of 1, and Bolt/HTTP clients see the
  constraint-validation status instead of a storage error. Every folder
  codec refusal drops the word `refused` (`folder codec 'F': <kind>: …`).
- A markdown checkpoint refuses two parallel relationships with the same
  source, type, target and properties instead of silently collapsing
  them into one link.
- The MCP server now caps every `read_cypher` / `write_cypher` result at 100 rows or 64 KiB of rendered rows, whichever binds first. A cut result carries `truncated: true` and a `rowCap` record (`{"kept":N,"total":M}`, plus `"by":"bytes"` for a byte cut); aggregates and a write's effect are still computed in full. `relate serve --mcp` gains `--max-rows` and `--max-output-bytes` (`RELATE_MAX_ROWS`, `RELATE_MAX_OUTPUT_BYTES`; `0` lifts a bound), and the cypher tools take a `max_rows` argument that can only lower the cap (ADR-0880).
- `EXPLAIN` and `PROFILE` plans now report `25` in `args.version` and the `Cypher 25` header of `string-representation`, matching the language version the statement ran under (it reported `5` before). `CYPHER 5` is still refused.
- Agent runs of the query CLI now also stop at 64 KiB of rendered rows, beside the 100-row cap (ADR-0880): the cut lands at whichever binds first, at least one row is always printed, and a byte cut adds `"by": "bytes"` to the `rowCap` record and names the byte budget in the stderr warning. `RELATE_MAX_OUTPUT_BYTES` sets the budget (`0` = unlimited), and `--max-rows 0` lifts both bounds.
- The `@relate/relate-wasm` bundle is now built for speed (`wasm-opt -O2`):
  scans run about twice as fast, and the bundle is about 15 MB raw (3.3 MB
  brotli) instead of 9.5 MB (2.4 MB). `scripts/build-wasm.sh --mode size`
  builds the previous size-optimized bundle.
- A filtered vector `SEARCH` (the inner `WHERE` over the index's
  `WITH [...]` properties) now pre-filters the candidate scan on those
  properties and scores only the surviving rows: a selective filter's cost
  follows the survivors instead of the whole label (≈35–80× faster at 1% /
  0.1% selectivity on the 100k×64 reference store, indicative). Results are
  unchanged. The diagnostic `RELATE_VECTOR_FILTER_FIRST=off` switch restores
  the score-everything-then-filter path (ADR-0892).
- `EXPLAIN` and `PROFILE` of a vector or fulltext `SEARCH` now name the index
  the candidates come from in the plan details — `(n:Msg), SEARCH VECTOR INDEX
  embeds, strategy: Walker`, `SEARCH FULLTEXT INDEX <name>`, or `SEARCH COMBINE
  (…)` — so the line no longer reads like a plain label scan. The operator
  name (`NodeByLabelScan`) and the query's behaviour are unchanged.
- A filtered vector `SEARCH` served by the binary companion (a
  BINARY-quantized index, the default) now pre-filters the companion's
  estimate sweep with the filter's survivor set: a selective filter's
  cost follows the survivors instead of the whole label (≈28–106× faster
  at 1% / 0.1% selectivity on the 100k×1024 reference store, indicative).
  Results are bit-identical to the previous companion path (ADR-0893).
  `RELATE_VECTOR_FILTER_FIRST=off` restores the score-first path for both
  the exact scan and the companion.
- `EXPLAIN` and `PROFILE` now show a `WHEN … THEN … ELSE` conditional's
  branches, and the body of a plain `CALL { … }`, as child operators marked
  by `BodyOf` (they were opaque), so a plan-based read-only gate sees a write
  inside a branch or a `CALL` body. The plan document stays `v1`; body
  children carry no metrics and are skipped by executed-operator walks, and
  statements with these clauses may gain notifications for their bodies.
- `EXPLAIN` and `PROFILE` now name the index behind a `STARTS WITH`,
  `CONTAINS` or `ENDS WITH` start: `NodeIndexSeekByRange` for `STARTS WITH`
  on a range-indexed property, and the new `NodeIndexContainsScan` and
  `NodeIndexEndsWithScan` for `CONTAINS` and `ENDS WITH` on a TEXT-indexed
  property (they were shown as `NodeByLabelScan`). The estimate is the
  index's candidate count, so the estimation-miss and eager-aggregation
  notices no longer fire on these starts. The plan document stays `v1`;
  the operators keep the scan's morsel strategy and batch facts.
  A `STARTS WITH` on a TEXT-indexed property with no range index is now
  served from the TEXT index's trigrams (it scanned the label before).
- A graph type's endpoint-label failure now names the relationship type, which end of the relationship lacks the label, the relationship id and the labels the endpoint node carries, so the offending edge can be found (REL8-1113).
- `relate::ClauseMetrics` and the wire plan metric types are no longer
  `Copy` (they now carry the `COMBINE` records); clone or borrow them.
- Opening a store from a checkpoint now holds less memory: each restored
  node's property storage is sized to its property count instead of the
  next power of two. On a 1.5M-node test store averaging 8.6 properties
  per node, property storage fell from about 1.0 GB to 0.67 GB. Writes to
  a restored node grow its storage as before.
- Rust API: `relate_core::Node` and `Relationship` no longer expose
  `labels`, `rel_type` and `properties` as public fields; read them
  through `labels()`, `rel_type()` and `properties()` and build values
  with `Node::new` / `Relationship::new` (`id`, `start` and `end` stay
  public fields). Behaviour is unchanged; the Python, C, Bolt and CLI
  surfaces are unaffected (ADR-0903).
- The in-memory graph shrinks for property-heavy stores: the engine's
  `Value` is 32 bytes (was 48) with the temporal and point variants boxed
  (ADR-0904), so every property slot and relationship payload costs 16
  bytes less — on a 5.4M-node StackOverflow store, steady memory after
  open drops from 10.8 GB to 9.0 GB. No wire-protocol or storage-format
  change; existing stores and clients are unaffected. Rust embedders
  constructing `Value::Temporal`/`Value::Point` directly move to the new
  `Value::temporal`/`Value::point` constructors.
- A local `LOAD CSV` with no CSV directory configured now says how to enable
  local files: `LOAD CSV file unavailable: local files are not enabled; set a
  directory with --load-csv-dir DIR or RELATE_LOAD_CSV_DIR` (it was only
  `LOAD CSV file unavailable`). Every other `LOAD CSV` denial keeps its text.
- Cut per-statement fixed overhead on the plan-cache hit and front-end paths:
  lazy statement clock and canned CSV fixture initialization, widened
  inline-route admission for shallow cached plans with auto-parameters (with
  live stack-headroom guard), single-pass front-end preview-gate and
  statement validation, and fewer heap allocations during lexing and
  normalization.
- Building a list or map inside an expression is faster. A list or map of
  scalars no longer pays the nested-depth walk, and a list comprehension no
  longer allocates a name per element. A 1M-step `reduce` over
  `head([x IN [s] | x])` runs about a third faster, a one-element list
  literal with `head` about a quarter faster, and a map-state `reduce` about
  a fifth faster.
- Reduced per-statement fixed overhead on the plan-cache hit and read-admission
  paths by caching a shared `Arc<SchemaSnapshot>` on `Graph` (invalidated on
  catalog, theater, or database mutations) and precomputing call-free
  plan-intrinsic gate facts on cached plans.
- Cut per-statement cache-hit overhead by fast-pathing `SinkProjection::new`
  when `ORDER BY` is empty, precomputing `plan_may_need_hit_veto` and
  `PostExplainFacts` on cached plan handles, skipping `token_changes` and
  `GraphPatternStats` in `admit_from_cache` when no commits occurred, and
  initializing `CancelSlot` lazily with an idle `CancelToken` reuse path.
- Opening a store written by a newer release now says so. The refusal names
  the format versions this release reads and tells you to open the store with
  a newer release (`unsupported snapshot version 9999: this store was written
  by a newer release (this one reads format versions 1 to 10); open it with a
  newer release`). The error class and exit code are unchanged.
- A uniqueness violation now names the constraint's label and property keys
  after its name: ``ConstraintValidationFailed: `p_id` uniqueness (label `P`,
  properties `id`)``. The old prefix, the error class and the Bolt status
  code are unchanged, and no property value is shown. The Rust
  `Error::UniquenessViolation` variant gains `label` and `properties`
  fields, so a `match` that names only `name` must add `..`.
- A safe-mode refusal (`SafeModeViolation`) is now a semantic error, not a
  syntax error: a policy the store was opened under is not a grammar failure,
  and the refusal of a write on a read-only session was already semantic. The
  Rust error is `Error::Semantic` (was `Error::Syntax`), the CLI JSON `kind` is
  `semantic` (was `syntax`; exit 6 and `validation_error` are unchanged), Bolt
  reports `Neo.ClientError.Statement.SemanticError` (was `SyntaxError`), and
  HTTP answers 400 with `42000` (was `42N06`). The `SafeModeViolation` token in
  the message is unchanged and still tells a policy refusal apart.
- An exclusive-create refusal — a `MustNotExist` open onto an existing
  store, and a clone, snapshot or restore destination that already
  exists — now reports the error kind `StoreAlreadyExists` instead of
  `StorageError`. The message text and the DB-API exception class are
  unchanged.
- Declared procedure parameter types are enforced on every call path, at
  both stages: a statically-typed computed argument (`CALL p(toString(1))`
  with `in :: INTEGER`) is refused at compile time, and a runtime value —
  a variable, a parameter, a column yielded by an earlier call — is
  refused per row with the typed `InvalidArgumentType` error
  (22G03/22N27), for local `DEFINE PROCEDURE`/`DEFINE FUNCTION` callables
  and registered/built-in procedures alike. Calls whose arguments satisfy
  the declared types keep running exactly as before (ADR-0917).
- Full-text `SEARCH` and `db.index.fulltext.query*` now rank every query
  shape (plain terms, `AND`/`OR`/`NOT`, `property:` qualifiers, boosts,
  fuzzy, wildcard, phrases, multi-field indexes) by one streaming merge of
  the clauses' posting lists instead of building a score table per clause.
  Warm top-10 queries over common terms run several times faster at 1M
  documents and allocate nothing proportional to a posting list; results,
  scores, tie order and the `FulltextScanPostingsRead` /
  `FulltextScanDocsScored` PROFILE counters are unchanged.
  Thanks to JayYun98 for the report and the reference patch (#1797).
- A vector search whose query vector has the wrong dimension for an index
  with a configured dimension now says which index and which dimensions:
  `Vector index 'emb' has a configured dimensionality of 4, but the
  provided vector has dimension 3.` It stays a `TypeError`
  (`Neo.ClientError.Statement.TypeError`); the previous text was the bare
  token `VectorIndexDimensionalityMismatch`.
- A property type constraint violation now names the entity that failed and
  both types, in Neo4j's shape: ``Node(0) with label `Sensor` required the
  property `embedding` to be of type `VECTOR<FLOAT32 NOT NULL>(4)`, but was
  of type `VECTOR<FLOAT32 NOT NULL>(3)` (constraint `n`)``. Relationship
  constraints read ``Relationship(id) with type `R` …``, and creating a
  constraint over existing bad data names the first violating entity. Only
  the message changed, not the error class or what is refused.
- Safe mode's unbounded-read refusal now says why a grouped aggregate such as
  `MATCH (n:Person) RETURN n.name, count(*)` is refused (a grouping key beside
  an aggregate is one row per distinct key) and what to do: add `LIMIT <n>` or
  return only aggregates. It no longer tells the user to "return an aggregate"
  when the statement already does. The rule is unchanged; the Rust, CLI and
  limitations docs say the same.
- `WriteBeforeCallInTransactions` errors now name the offending write clause,
  state the two remedies (run the write as a separate statement first or move
  it inside the subquery), and carry the write clause's resolved `line`,
  `column`, and `offset` across WASM, CLI, Bolt, HTTP, C ABI, and language
  clients (ADR-0921).
- The `chronological-comparisons` preview feature no longer exists. A
  `RELATE_PREVIEW` value, `--preview` flag or `relate.yaml` `preview:`
  entry that names it now fails the open as an unknown feature; remove
  the name.
- Full-text term resolution no longer scales with unrelated data: `term~0`
  is one dictionary probe, and an AND with a required clause nothing can
  satisfy reads no posting list.
- A local function whose braced body is one `RETURN <expr> LIMIT 1`
  (`DEFINE FUNCTION f(x) { RETURN x % 7 AS r LIMIT 1 }`) is expanded into
  the call site like the expression-bodied `= <expr>` form: a call costs
  about what the written expression costs, spends no nested-evaluation
  budget, and is no longer capped at 500,000 calls per statement. Bodies
  with another clause, a typed parameter or a non-parameter variable, and
  every procedure, run as before (ADR-0924).
- A local function whose body calls another local function that cannot be
  expanded itself (a `reduce` or comprehension body) is still expanded into
  its call site: the helper runs as a subquery only on the calls that reach
  it, so the function is no longer capped at 500,000 calls per statement
  and no longer pays the subquery cost on every call (ADR-0925).

### Deprecated

- The misspelled aggregate spellings `stdev_pop` and `stdev_samp` are
  deprecated in favor of the GQL standard spellings `stdDev_pop` and
  `stdDev_samp`: still callable and executing identically to
  `stDevP`/`stDev`, but each call site now raises one `01N01`
  `FeatureDeprecationWarning` on `EXPLAIN`/`PROFILE` — any casing, any
  clause position, `CALL { … }` bodies included — and `SHOW FUNCTIONS`
  marks the two rows `isDeprecated` with the replacement in `deprecatedBy`
  (ADR-0918). `stDev`, `stDevP`, `stddev_pop` and `stddev_samp` are
  unchanged.

### Removed

- `relate_storage::BundleVfs::path()` — it had no callers; the backing
  variant is the one host-vs-bytes discriminator, and the bytes form has
  no host file to name.
- `relate-catalog`'s `IndexDef::index_text` method, orphaned by the fix:
  the index schema text now renders through `index_schema_text` with the
  property from the one legacy-encoding decode
  (`IndexKindSpec::from_legacy_property`).

### Fixed

- Pattern-position negated labels now use range-index seeks: a MATCH
  node pattern like `(x:Cell&!Symbol {id: …})` seeks the positive
  labels' index and filters the full label expression per candidate,
  matching the plan and cost of the WHERE spelling (`WHERE NOT
  x:Symbol`) — previously it scanned every node (72,000 db hits vs 2
  at 3,000 indexed nodes). PROFILE narrates the seek
  (`NodeIndexSeek` / `NodeByLabelSeek` with the residual filter
  detail) instead of a fused `NodeByLabelScan`. Bare negation
  (`!Symbol`) and top-level disjunction (`A|B`) keep today's plans;
  write-side rejection of negated label expressions is unchanged.
- Map-literal key reads, list-comprehension and `tail()` elements, and
  `keys()` returns are typed at compile time, as in Neo4j:
  `RETURN {k: 'a'}['k'] * 2`, `RETURN {k: 'a'}.k * 2` and
  `WITH {k: 'a'} AS m RETURN m['k'] * 2` fail with `Type mismatch:
  expected Float, Integer or Duration but was String` before any row is
  read, instead of a run-time type error, and `[x IN ['a'] | x][0] * 2`,
  `tail(['a','b'])[0] * 2` and `keys({a:1})[0] * 2` name their element
  kind too. Variable keys, absent keys (null), heterogeneous lists and
  property-iterated inputs keep their per-row behavior.
- `collect()` over a property read lists every candidate element type in
  the mismatch sentence: `MATCH (n) RETURN collect(n.x) * 2` names the
  twenty-five `List<…>` kinds of the property domain where it named
  `List<T>`, for the direct form and an alias (`WITH n.x AS v RETURN
  collect(v) * 2`) alike. `collect(null)` and a parameter argument keep
  `List<T>`.
- `EXISTS` / `NOT EXISTS` bodies over unbounded path patterns hang no
  more: a `WHERE` conjunct naming two variables, a self-target
  (`(s)-[:R*]->(s)`), a sole quantified group (`((x)-[:R]->(y))+`) and a
  body closed by a trailing `RETURN` now ride the frontier evaluation —
  halting at the first witness for true verdicts, terminating at the
  reachability fixpoint for false ones — where they previously hung the
  statement on cyclic graphs. Answers on shapes that answered before are
  unchanged.
- A range slice over a `||` of two string literals (`('a' || 'b')[1..]`)
  is now the compile-time type mismatch, like `'ab'[1..]`, instead of
  answering a substring.
- A simple `CASE` evaluates its test expression once, not once per `WHEN`
  arm. `CASE rand() WHEN < 0.5 THEN … WHEN >= 0.5 THEN … END` could fall
  through to `ELSE` about a quarter of the time because each arm drew a new
  `rand()`; a test expression that calls a function, runs a subquery or
  holds an aggregate is now evaluated one time per `CASE` evaluation, as
  Neo4j does. Variables, properties, literals and parameters keep their
  existing plan.
- A property named by a vector index is no longer written into a markdown
  note's frontmatter; it lives in the sidecar embeddings map as ADR-0406
  specifies, so vaults with embeddings stay readable and re-embedding no
  longer rewrites every note.
- `datetime.truncate` on a named-zone datetime now takes the offset the
  zone has at the truncated time, so truncating across a DST change no
  longer keeps the input's offset (`2024-03-10T00:00-05:00`, not `-04:00`).
- `CALL db.checkpoint()` now forces a checkpoint and yields
  `success, message`, instead of failing with `ProcedureNotFound` while
  `SHOW PROCEDURES` listed it. It runs as a whole statement outside an
  explicit transaction, so clients of `relate serve` can flush a store's
  files on demand (ADR-0839).
- The reference function docs no longer list `asinh`, `acosh` and `atanh`
  as implemented — the spellings answer as unknown functions (they are
  APOC's `apoc.math.*`, not Cypher; Neo4j ships none of them) — and now
  name the engine's real hyperbolic set, `sinh`, `cosh`, `tanh`, `coth`,
  which `coth` was missing from (REL8-1227)
- `relate run <unknown>` no longer claims a first-party extension is
  available for any unresolvable name: the discovery error now names
  the two discovery verbs — `relate extension list --available` (what
  the channel carries) and `relate extension install <name>` (how to
  install one) — and still never fetches (ADR-0840).
- `relate info --json` no longer reports a constraint-backed index's
  internal storage key as its `property` (`name#RANGE#project_name`);
  every index row now carries the bare property name (comma-joined for
  a composite index row) and the index kind in a new `type` field
  (`RANGE`, `FULLTEXT`, …), matching the table form and `SHOW INDEXES`.
- `PROFILE` now records operator metrics (`Rows`, `Time (ms)`, `Total (ms)`,
  `Db Hits`, `Memory (Bytes)`) on `EagerAggregation` and sibling `MATCH`
  operators folded or fused into a preceding `MATCH` clause instead of leaving
  them unmeasured (`-`), and `--mode speedscope` exports those plans without
  failing with `an operator carries no PROFILE metrics` or collapsing folded
  operators to zero width.
- A markdown store now refuses a `CREATE` that duplicates a label's key
  property at write time (`ConstraintValidationFailed`), instead of
  committing it and then failing every later checkpoint. The learned key
  of each label is an implicit uniqueness constraint
  (`markdown_key_<Label>_<key>`, ADR-0841).
- `EXPLAIN` and `PROFILE` name a POINT-index start: a `point.distance` or
  `point.withinBBox` window served by the label's POINT index now plans as
  `NodeIndexSeekByRange` with a `POINT INDEX …` details line and the window's
  own row estimate, instead of a `NodeByLabelScan` priced at the whole label.
  The eager-aggregation and estimation-miss notices that read that estimate no
  longer fire for the statement.
- A list or map bound by a leading `WITH` and read inside a `reduce`,
  comprehension or per-row projection is no longer rebuilt at every
  evaluation: `WITH {k0: 0, …, k15: 15} AS m RETURN reduce(t = 0, x IN
  range(1, 1000000) | t + m.k1)` runs in about 0.12 s instead of about
  1.5 s (a 12× regression since 1.5.0). The constant is built once and
  shared; a `MATCH` `WHERE` still sees the literal list for seeks.
- `CALL … IN TRANSACTIONS … ON ERROR BREAK` and `ON ERROR CONTINUE` no longer
  absorb the per-statement `NestedEvaluationBudgetExceeded` refusal: a loop
  that exhausts the budget now fails with it instead of ending normally with a
  truncated result.
- Procedure `YIELD` bindings (aliased and unaliased) are now visible inside
  `EXISTS`, `COUNT`, and `COLLECT` subqueries in a `CALL ... YIELD ... WHERE`
  clause instead of failing with `UndefinedVariable` (REL8-2509).
- `WITH DISTINCT *`, `RETURN *`, and `OPTIONAL CALL` now preserve all in-scope
  variables across naked and scoped `CALL` subqueries, `LOAD CSV`, procedure
  `YIELD`, `SHOW`, `REPORT STATUS`, `WHEN`/`ELSE`, and `NEXT` stages, including
  on zero-row results and empty `OPTIONAL CALL` bodies (REL8-2508).
- `x IN $list` queries past 65,536 elements or 1 MiB of strings no longer fall
  back to a linear scan: the membership index is now scoped to each statement
  and parallel worker with speculative workspace accounting, and `RangeSeek::In`
  candidate re-checks reuse the same indexed membership lookup.
- A bare `OPTIONAL CALL { … RETURN * }` (or naked `CALL { … }`) over a non-empty
  outer scope no longer rejects with `VariableAlreadyBound` on the outer variables
  it preserves: the subquery body starts closed, its `RETURN *` exports only what
  the body itself binds, and `OPTIONAL` null-pads those onto the preserved outer
  row (REL8-3139).
- Cypher explicit `GROUP BY` validation now rejects invalid alias references,
  invalid grouping-key shapes, and ungrouped outer-scope references inside
  `EXISTS`/`COUNT`/`COLLECT` subquery expressions instead of accepting or
  misdiagnosing them.
- `ALTER CURRENT GRAPH TYPE SET` documents that it replaces independent
  (`CREATE CONSTRAINT`) constraints as Neo4j does; a test pins the behavior.
- A path with a `NaN` node or relationship property no longer compares unequal
  to itself: path `=`, `<>`, and `IN` now compare entity IDs rather than
  stored property maps (REL8-3149).
- `ORDER BY` now accepts a key that verbatim repeats a projected item even when
  a scalar alias in the same `RETURN`/`WITH` clause reuses the item's variable
  name (`RETURN c1.title AS t, 1 AS c1 ORDER BY c1.title`), matching Neo4j
  (REL8-3145).
- `coalesce()` now stops at its first non-null argument, so a later argument
  that would raise an error (such as `1 / 0`) is no longer evaluated
  (REL8-3156).
- A quantified path pattern inside `EXISTS`, `COUNT`, or `COLLECT` in the
  `WHERE` or `ORDER BY` of an aggregating or `DISTINCT` projection can now
  declare a group variable reusing a name the projection dropped, instead of
  failing with `GroupVariableReuse` (REL8-3155).
- `linenumber()` and `file()` now return the current `LOAD CSV` row's line
  number and file URL inside `COLLECT`, `COUNT`, `EXISTS`, and `CALL` subquery
  bodies instead of `null`.
- Relationship delete/recreate loops ("move a pointer relationship")
  keep a stable per-delete cost: the sealed tier's tombstones are
  id-keyed instead of linearly scanned per delete, and a commit reclaims
  the adjacency hops of deletes no pinned snapshot can still see instead
  of leaving them for the next checkpoint (ADR-0850). A 2,000-cycle
  relink loop that grew 0.07 → 0.36 s across consecutive runs now runs
  every run at the first run's cost.
- A `MATCH` whose key is a nondeterministic expression
  (`MATCH (p:Person {id: toInteger(rand() * 1000) + 1})`) no longer
  matches nothing: the key is evaluated once per entering row instead of
  once for the index lookup and again for each candidate (ADR-0851).
- An interpolated string with an unescaped `}` in its literal text
  (`s"{1}}"`) is now a syntax error, like Neo4j, instead of keeping the
  brace. Write `\}` for a literal closing brace.
- `string.indexOf`, `string.join` and `string.regexReplace` now reject a
  wrong argument count at compile time (`Too many parameters for function
  'string.indexOf'`) instead of ignoring extra arguments.
- A pattern comprehension body that quantifies a relationship
  (`[(a)-[:KNOWS]->{1,2}(b) | b]`, `-->+`, `-->*`) is now a syntax error,
  as in Neo4j, instead of running as a variable-length match. The legacy
  `[:KNOWS*1..2]` form stays legal.
- `LOAD CSV` reads an empty unquoted field (`7,,9`) as `null` instead of
  the empty string, in list rows and `WITH HEADERS` map rows alike, so
  `IS NULL` holds on it; a quoted empty field (`""`) stays `''`.
- Strict comparison of two equal UUIDs (`u < u`, `u > u`) now returns `null`
  instead of `false`, matching Neo4j: UUIDs are unordered. `<=`, `>=`, `=`
  and `<>` are unchanged.
- `SET n = null` (and any map-replacement source that evaluates to null,
  such as `properties(m)` over an unmatched optional pattern) now fails
  with a type error on a present target, like `SET n += null`, instead of
  silently clearing the target's properties.
- A bare `.` in `=~` and `string.regexReplace` no longer matches `\r`,
  NEL (U+0085), U+2028 or U+2029 outside dot-all mode, matching the
  Java regex dialect: `'a\rb' =~ 'a.b'` is now `false`. Inline `(?s)`
  and the scoped `(?s:…)` still let `.` match every character.
- `allReduce()` with a statically known accumulator and reduction step of
  incompatible types (`allReduce(r = 1, x IN [] | 1.5, false)`) is now a
  compile-time type mismatch, even over an empty list, instead of
  answering `true`.
- Aggregate arguments now reject `rand()` and `randomUUID()` wherever they
  hide (under `CASE`, list and map literals, comprehensions, subscripts,
  map projections, nested subqueries) with the compile-time
  `NonConstantExpression` Neo4j raises, instead of answering a count.
- Reading a node or relationship after an earlier `CALL { … } IN
  TRANSACTIONS` batch deleted it no longer fails with an internal
  "has no store entry" error: `properties()`, `keys()` and `{.*}` return
  the empty map, property reads return `null`, `labels()` returns an
  empty list and `type()` returns `null`, matching Neo4j. Reading an
  entity deleted earlier in the same transaction still raises
  `DeletedEntityAccess`.
- Unaliased `RETURN` columns for function calls now preserve the spelling
  written in the query (capitalization, GQL aliases, constructor names, and
  outer parentheses), matching Neo4j instead of rewriting them to the
  canonical internal name — for example, `Count([1])`,
  `percentile_cont(3.0, 0.5)`, `stdev_samp(v)`, and
  `Vector([1, 2], 2, INTEGER8)` now appear as those column names instead of
  `count([1])`, `percentileCont(3.0, 0.5)`, `stDev(v)`, and
  `vector([1, 2], 2, INTEGER8)` (REL8-3181).
- `USING POINT INDEX` query planner hints now parse, validate, and execute
  instead of failing with a syntax error — e.g.
  `MATCH (n:PtC) USING POINT INDEX n:PtC(v) WHERE n.v = point({x: 1.0, y: 2.0}) RETURN n.id`.
  Compatible equality, `point.withinBBox`, and bounded `point.distance`
  predicates fulfil the hint, while `IS NOT NULL`-only predicates remain
  rejected (`42N76`).
- `randomUUID()` now generates RFC 9562 version-4 UUID strings (122 random
  bits, version nibble `4`, variant digit `8`–`b`) matching Neo4j, instead
  of version-7 UUIDs: `substring(toString(randomUUID()), 14, 1)` now
  returns `'4'`. The 36-character lowercase hyphenated `STRING` return
  format and `uuid()` (native `UUID` value, version 7) are unchanged.
- Duplicate `CREATE LOOKUP INDEX` statements (for example,
  `CREATE LOOKUP INDEX l FOR (n) ON EACH labels(n)`) now fail with
  `EquivalentSchemaRuleAlreadyExists` (`22N70`) instead of silently
  succeeding alongside the default node and relationship lookup indexes;
  `IF NOT EXISTS` stays a no-op and default lookup name collisions fail
  with `22N71`.
- `ORDER BY` after `DISTINCT`, implicit aggregation, or `GROUP BY` now
  matches projected function expressions case-insensitively on the
  function name (for example `RETURN DISTINCT abs(n.age) ORDER BY
  ABS(n.age)`) instead of failing with `UndefinedVariable`, while
  preserving projected column display names and keeping variables,
  property keys, and other identifiers case-sensitive.
- A keyword-spelled variable such as `limit`, `skip` or `order` now parses as the test operand of a simple `CASE`:
  `WITH 1 AS limit RETURN CASE limit WHEN 0 THEN 0 ELSE 1 END` returns `1` instead of a syntax error, matching Neo4j.
- `toString()`, `toStringOrNull()`, `toStringList()`, interpolated
  strings, and bare vector display now spell 64-bit vector coordinate
  widths explicitly as `INTEGER64` and `FLOAT64` (matching Neo4j) instead
  of `INTEGER` and `FLOAT` (e.g.
  `toString(vector([1, 2, 3], 3, INTEGER))` →
  `"vector([1, 2, 3], 3, INTEGER64)"`). Explicit smaller widths
  (`INTEGER8`, `INTEGER16`, `INTEGER32`, `FLOAT32`), `valueType()`, and
  wire/recording encodings are unchanged.
- Cosine vector index queries (`SEARCH` and `db.index.vector.queryNodes` /
  `queryRelationships`) now reject zero query vectors and non-finite
  coordinates or L2 norms with `ArgumentError` instead of returning zero rows;
  Euclidean vector index queries still accept zero query vectors.
- An empty interpolated string literal (`s""`, `s''`, `S""`, `S''`) now
  evaluates to the empty string instead of failing with
  `InvalidNumberOfArguments`, matching Neo4j (`RETURN s"" AS r` returns
  `""`).
- A composite index hint such as `USING INDEX n:Comp(a, b)` now needs an
  index-servable predicate on every hinted property, as Neo4j requires; a
  query constraining only `n.a` fails with the unfulfillable-hint error
  instead of running.
- `GROUP BY ()` directly before `NEXT` (or another contextual clause word
  such as `FILTER`, `LET` or `OFFSET`) now reads as the empty grouping set
  instead of failing with a parse error: `RETURN count(*) AS c GROUP BY ()
  NEXT RETURN c` returns `c = 1`.
- A constant projection beside an aggregate over no input rows with an
  explicit empty grouping (`UNWIND [] AS u RETURN 1 AS x, count(*) AS m
  GROUP BY ()`) now answers the constant (`x = 1`) instead of null.
- `LOAD CSV` now drops a UTF-8 byte-order mark at the start of a local or
  remote CSV source, so the first header or field no longer carries
  `\u{FEFF}` and `WITH HEADERS` lookups of the first column no longer
  answer `null`.
- `CALL db.awaitIndex('<name>')` now runs: the procedure `SHOW PROCEDURES` listed
  failed with `ProcedureNotFound`. Indexes build synchronously, so an existing
  index returns at once with no rows, and a name no index carries fails with
  `NoSuchIndex`.
- Vector index queries (`SEARCH` and `db.index.vector.queryNodes` /
  `queryRelationships`) now reject a query coordinate beyond the FLOAT32
  range with `ArgumentError` instead of returning results, on cosine and
  euclidean indexes alike.
- `vector_distance` and `vector_norm` metric keywords (`DOT`, `COSINE`,
  `EUCLIDEAN`, …) no longer fail under `GROUP BY` or in aggregating
  projections.
- A map comprehension's local variables no longer fail as undefined in a
  post-projection `ORDER BY` or `WHERE`:
  `MATCH (n) RETURN count(*) AS c ORDER BY { x IN ['a'] | x: x }` now runs.
- A read query ending in `FINISH` no longer collects the rows it discards:
  `MATCH (a), (b), … FINISH` over a large Cartesian product now completes
  with an empty result instead of a resource-limit or expression-cap error.
  Rows are still produced, so errors they raise and writes before `FINISH`
  are unchanged.
- `CALL … IN TRANSACTIONS … ON ERROR BREAK` no longer re-derives the
  body's export columns, rebuilds the status map, and re-measures the
  workspace charge for every residual row after the break: the drain
  caches the per-statement shape and emits the never-started rows in
  bounded batches — 0.20 s instead of 0.56 s for 1M residual rows
  (REL8-2706). The residual rows are still all emitted, as Neo4j's
  semantics require.
- Two consecutive `MATCH` clauses whose first is one bare node the second
  reuses (`MATCH (f:Person) MATCH (f)-[:FOLLOWS]->(p:Person)`) now plan as
  the single relationship pattern they mean, so the aggregate path fold
  answers them like the one-pattern and comma spellings. On a 100k-node,
  2.4M-edge graph such a statement failed with "tried to build a single
  value of 256 MB" because a cross-clause hash join built the whole second
  pattern when it walked barely fewer edges than expanding per row; the
  join now needs to walk at most half the edges of the nested expansion,
  and the statement runs.
- `LOAD CSV` now treats `\"` as `"` and `\\` as `\` inside quoted fields
  alongside `""`, matching Neo4j's default quoting (`"a\"b"` reads as `a"b`
  instead of closing the field early as `a\b"`). Other backslash sequences
  inside quotes and all backslashes outside quotes remain literal.
- A JSON parameter integer outside the INTEGER range (for example
  `18446744073709551616` or `-9223372036854775809`) is now an `integer exceeds
  i64 range` error on the CLI, HTTP, MCP, FFI and WASM surfaces. It used to
  bind silently as a lossy FLOAT once past `u64`. Write `1e20` or
  `100000000000000000000.0` for a FLOAT.
- `tx.setMetaData` now attaches a map to the current transaction and `tx.getMetaData` reads it back, instead of always answering `{source: "cip230"}`. An explicit transaction keeps the map until commit or rollback, a second set replaces it, and an autocommit statement is its own transaction.
- `LOAD CSV` no longer refuses a file or remote body that holds malformed
  UTF-8: each malformed byte sequence reads as U+FFFD, as in Neo4j. Valid
  UTF-8 is unchanged.
- Vector `SEARCH` queries with a row-invariant query vector whose dimensionality does not match the target vector index now fail with `VectorIndexDimensionalityMismatch` (`22N38`) even when upstream input is empty, `LIMIT 0` short-circuits, or a pre-bound entity is `null`.
- `LOAD CSV` now ends a record at a lone carriage return (`\r`) outside
  quotes, as Neo4j does, so a CR-only file loads one row per record
  instead of one row with `\r` inside its fields. `\r\n` and `\n` still
  break once each, and a `\r` inside a quoted field stays data.
- `file()` after `LOAD CSV FROM 'file:///…'` now omits the `file:` scheme
  (`///people.csv`), matching Neo4j. Bare paths and `http(s)` URLs are
  unchanged.
- Conflicting leaf-plan hints on the same variable within a query graph (such as
  `USING INDEX` paired with `USING SCAN`, or competing `USING INDEX` hints under
  conjunction) and unfulfillable `USING SCAN` hints are now rejected with `42N76`
  (`SyntaxError`) instead of running silently.
- `LOAD CSV` now rejects a character after a quoted field's closing quote
  (`"d"e`), as Neo4j does, instead of loading the malformed field. Only
  the field terminator or a record break may follow the closing quote.
- Side-effect-free read prefixes before `LIMIT 0` (including intermediate
  `WITH ... LIMIT 0` barriers) now short-circuit instead of expanding
  exponential path traversals, while preserving static/bound validation errors
  and earlier write side effects.
- `PROFILE` of an aggregate a fold answers reports the rows the `MATCH`
  matched as the seek's or expansion's `Rows`, as 1.5.0 did, instead of the
  one folded row (or the group count), and no longer raises a spurious
  `EstimationMiss` for a right estimate. `MATCH (t:Town) WHERE t.pop < 28
  RETURN count(t)` shows the index seek at 27 rows, not 1; the same holds for
  the relationship count, the grouped and `sum` path folds and the distinct
  count. Reported by Harsh Bhanushali (#1580).
- Statements that chain updating clauses over more than 1,024 rows now give
  the serial clause-order result. Before, `UNWIND range(1, 5000) AS x MERGE
  (m:Zed {name: 'Heat'}) SET m.name = 'a'` created five nodes, two writes of
  one key landed out of order, a read of a key another clause writes saw
  only part of the writes, and a returned entity carried an early batch's
  state. Clauses that touch disjoint labels and keys keep streaming batch by
  batch.
- `RELATE_CHECKPOINT_INTERVAL_SECS` with a value that is not a
  non-negative whole number now fails the open naming the variable and the
  value, instead of silently using the 300 s default.
- A blank `RELATE_LOAD_CSV_DIR` or `RELATE_SHARD_TARGET_BYTES` now means
  unset (local `LOAD CSV` stays denied; the 256 MiB shard default applies),
  like every other value variable, instead of failing the open or the
  checkpoint.
- A pattern comprehension whose pattern names an outer scalar, list or map
  binding is now the compile-time `VariableTypeConflict` Neo4j raises —
  including in an `ORDER BY` key over a shadowing alias
  (`RETURN 7 AS c1 ORDER BY size([(c1)-[:KNOWS]-(x) | 1])`), which was
  accepted and sorted every row as null — and under a `size(...) > 0`
  emptiness test. A runtime non-node value reaching such a pattern in an
  `ORDER BY` key now fails the statement instead of sorting as null.
- A long `CALL { … } IN TRANSACTIONS` loop whose body evaluates a per-node
  `EXISTS` no longer exhausts the nested-evaluation budget partway through
  on single-threaded engines (the WASM build): each batch is now its own
  budget window, so the statement commits every round it does natively.
- The `--vortex-store` help entries (`relate --help` and `relate serve --help`
  in a build with the `vortex-store` feature) no longer cite internal
  decision-record numbers.
- `PROFILE` of the remaining folded aggregates reports the rows the `MATCH`
  matched as the operator's `Rows`, not the one folded row (or the group
  count), and no longer raises a spurious `EstimationMiss` for a right
  estimate: the variable-length and quantified `count(*)`, the directed
  trail-depth count (`RETURN length(p), count(*)`), and the shortest-path
  count. `MATCH (a:P)-[:F*1..2]->(b:P) RETURN count(*)` now shows the
  expansion at the number of walks it counted instead of 1.
- `range()` and `coll.flatten()` are charged the exact buffer they allocate
  instead of its next power of two, so a list that fits the per-value
  expression cap (`--expression-memory-limit`, default 256 MiB) is no longer
  refused: `range(1, 4194305)` was reported as a 384 MB value against the
  cap although its buffer is 192 MiB. Under the default cap the limit is now
  5,592,404 elements (a list slot is 48 bytes); the CLI spec states it.
- A string-returning builtin (`toUpper`, `toLower`, `upper`, `lower`,
  `trim`, `ltrim`, `rtrim`, `btrim`, `replace`, `substring`, `left`,
  `right`, `normalize`) used where a boolean
  or a number is required now fails at compile time with the type-mismatch
  error, as Neo4j does, instead of answering per row (`WHERE toUpper(n.x)`
  and `toUpper(n.x) * 2` on a store with no matching rows no longer return
  an empty result).
- A `\uXXXX` escape in a string literal that names a surrogate and is not
  half of an adjacent high-then-low pair is now one U+FFFD replacement
  character, as in Neo4j, instead of failing with `InvalidUnicodeLiteral`:
  `RETURN size('\uD83D')` returns `1`. A valid pair still names one code
  point, and a malformed escape (too few or non-hex digits) still fails.
- A pre-verb `--snapshot-format` on a lifecycle verb is now a usage error
  (exit 2) instead of a silently-dropped flag: `relate --snapshot-format
  json clone a b` used to exit 0 and leave the clone at the source codec.
  `clone` and `serve` name their own spelling (`clone --to-snapshot-format`,
  `serve --snapshot-format`); `info`, `push`, `pull`, `import`, `run`,
  `extension` and `agent-context` state the refusal. The statement
  session still takes the flag. A pre-verb `--read-only` before `push`
  or `clone` is a usage error as well, with a regression pin.
- `relate import` registers the id index it builds as a real index: id lookups on imported labels seek the index instead of scanning, and `CREATE INDEX IF NOT EXISTS` on the same property no longer conflicts.
- `WITH range(...) AS xs UNWIND xs AS i …` streams through the generator
  like the direct `UNWIND range(...)` form when every read of the
  variable is an `UNWIND` — the 50M-element shape that refused at the
  single-value cap now answers, and peak memory no longer follows N
  (REL8-3263). The list is still built (and the cap still applies) when
  the variable is read anywhere else, is volatile, reads a row variable,
  or is rebound.
- A read-only `CALL { }` subquery whose result feeds a `WITH`/`RETURN` now pulls
  its outer rows one at a time instead of collecting them first, so peak memory
  no longer grows with the number of outer rows. `UNWIND range(1, 1600000) AS i
  CALL (i) { RETURN i * 2 AS x } RETURN sum(x)` peaks at about 20 MB instead of
  about 366 MB; the answer, `PROFILE` row counts and the writing-body behaviour
  (which still runs after its input is complete) are unchanged (ADR-0555).
- Python binding: a `str` containing a lone surrogate (such as
  `os.fsdecode` on non-UTF-8 bytes) now raises `UnicodeEncodeError`
  when passed as a query parameter value, map key, or parameter name,
  instead of silently storing U+FFFD replacement characters or raising
  `ProgrammingError: ... keys must be strings, got a key of type 'str'`.
- `UNWIND`, `LOAD CSV` and a row-producing procedure `CALL` that follow another
  generator or an expansion now pull their outer rows one at a time instead of
  collecting them first, so peak memory no longer grows with the number of
  outer rows. `UNWIND range(1, 1000000) AS i UNWIND [1, 2] AS j RETURN count(*)`
  peaks at about 19 MB instead of about 236 MB, and a three-deep chain at 20 MB
  instead of 451 MB. A nested `UNWIND` over a large expansion that a small
  memory pool used to refuse now answers; results and `PROFILE` row counts are
  unchanged (ADR-0555).
- `+`'s operand error now types statically wherever written, matching the
  reference's four sentences by left domain: a numeric left wants
  `Float, Integer, String or List<T>`, a duration left
  `String, Duration, Date, Time, LocalTime, LocalDateTime, DateTime or
  List<T>`, an instant left `String, Duration or List<T>`, and any other
  decided left `String or List<T>` — `WHERE true + 1` and
  `RETURN 1 + true` reject at compile time instead of answering
  silently. A String, List or Map (the CIP map merge) on either side
  still rescues, and undecided operands keep their runtime answers
  (REL8-2891).
- JavaScript client: a string containing a lone surrogate (an unpaired
  or reversed UTF-16 surrogate unit) now throws a `TypeError` when
  passed as a query parameter value, nested map key, or parameter name,
  or used as the statement text, instead of silently crossing as U+FFFD
  replacement characters.
- Java client: a `String` containing a lone surrogate now throws
  `IllegalArgumentException` (cause `CharacterCodingException`) when
  passed as a query parameter value, list element, nested map key,
  parameter name, query text, store uri, clone destination, or
  namespace name, instead of silently crossing the C ABI with the lone
  surrogate rewritten to `?`. An interior NUL in any of those
  NUL-terminated crossings now refuses the same way instead of
  silently truncating at it (parameter string values still bind
  interior NULs whole). JNA's marshaling charset is pinned to UTF-8 at
  load, and a null in any caller-typed crossing (parameter name, query
  text, store uri, namespace name) refuses client-side instead of
  surfacing an engine-shaped error.
- WASM package (`@relate/relate-wasm`): a JS string containing a lone
  surrogate — in `query`/`script`, or a hand-built `paramsJson` — now
  answers an `error` envelope naming the well-formedness rule, instead
  of silently crossing with the surrogate replaced by U+FFFD; a
  non-string argument is refused the same way, never a trap. Surrogate
  pairs (an emoji) cross untouched, and `JSON.stringify`'s escaped form
  keeps the engine's own `invalid params JSON` refusal.
- .NET client: a `string` containing a lone UTF-16 surrogate (low, high or
  a reversed pair) now throws `ArgumentException` naming the offending
  parameter path when passed as a query parameter value, list element,
  map key, parameter name, or inside statement text, instead of silently
  storing U+FFFD replacement characters; valid surrogate pairs round-trip
  unchanged.
- Removing labels or deleting nodes inside a `CALL … IN TRANSACTIONS` batch no
  longer slows down subsequent rounds of the same statement; committed batches
  now advance the statement's snapshot pin so dead label postings reclaim
  immediately, and deferred label-index suspects under older concurrent pins
  skip re-checks until the snapshot horizon reaches their unlock timestamp.
- Markdown vaults no longer wedge on prose filenames: key-property
  inference never offers a label's body properties (and both load and
  checkpoint refuse a body property resolved as key), and over-long
  stems or folder paths refuse at plan time naming the node and the
  key-pin remedy instead of failing mid-apply with `ENAMETOOLONG`
  (ADR-0875).
- Markdown stores refuse label-less writes at commit through the folder
  commit gate — a bare `CREATE (n)`, a bare variable in a `CREATE`
  pattern, or removing a node's last label — so failed statements,
  transactions, and batches never leave unlabeled ghost nodes behind to
  poison subsequent checkpoints (ADR-0875).
- A statement cancelled or deadline-expired while the planner's far-node probe
  evaluated a pattern property map now aborts there, and a property map that
  blows the expression budget fails with its capacity error, instead of the
  probe silently dropping its property seeks and planning without them.
- A plain `CREATE … IF NOT EXISTS` of an index or constraint that was skipped
  because an existing object holds the name or schema, and a `DROP … IF
  EXISTS` of a missing one, now report their `IndexOrConstraintAlreadyExists`
  / `IndexOrConstraintDoesNotExist` notification on every surface, as their
  `EXPLAIN` already did, instead of returning an empty list (ADR-0876).
- Nested-database refusal errors during storage open and offline adoption now name the invoking operation (`open refuses …` and `offline adoption refuses …`) instead of reporting `reset refuses …`.
- `CALL () { USE neo4j … }` now runs like `CALL { USE neo4j … }`: a bare or
  dotted `USE` graph name inside a scope-clause subquery is a graph name, not
  a variable, instead of failing with `UndefinedVariable`.
- A parameter referenced only inside a catalog/admin clause (`SHOW
  DATABASES YIELD name WHERE name = $p`, `TERMINATE TRANSACTIONS $t`,
  `OPTIONS $p`) now rides the parameter predicate: the admission gate
  refuses it before dispatch, and EXPLAIN carries the 01N60
  ParameterMissing notice, matching the reference server (REL8-1843).
  The run-time refusal is unchanged.
- A `CREATE INDEX` or `CREATE CONSTRAINT` that a same-name or equivalent
  index or constraint blocks now fails with the Neo4j reference error class
  (`22N65`, `22N66`, `22N67`, `22N70`, `22N71`) instead of a generic
  semantic error, and a `SEARCH` naming an index of another kind (for
  example a uniqueness constraint's backing index) raises the typed
  `WrongIndexType` error in Rust (ADR-0878).
- A `USE` nested in a `CALL` subquery that names a graph other than the
  session's (`CALL { USE system … }` on a `neo4j` session) now fails with the
  42NA5 "Multiple graphs in the same query not allowed here" error, as ADR-0116
  states and Neo4j does, instead of routing the whole statement to the nested
  graph and answering a system-database clause error.
- `relate --help` now says `--param N=V` parses `V` as JSON including
  arrays and maps, not only scalars. The flag already bound
  `--param 'p=[1,2]'` and `--param 'p={"a":1}'`; only the help text was
  wrong.
- `relate serve --help` and the CLI, Bolt and HTTP specs no longer imply the
  hosted Neo4j Browser and Console defaults make a working connection: the
  default `--origin` / `--ws-allow-origin` set only admits those pages'
  Origin, and `serve` has no TLS, so the https-only hosted pages need a
  TLS-terminating proxy in front of `serve`.
- `SHOW SETTINGS` reports a store's exclusion list as
  `relate.folder.exclude`, matching the `relate.yaml` key that declares
  it, instead of `relate.markdown.exclude`.
- A read-only open of a checkpointed store whose WAL directory holds no
  segment (for example a store copied without its empty trailing segment)
  now succeeds and creates no files, instead of failing with "read-only
  open requires an existing WAL".
- `relate clone` on a Neo4j dump (or any regular file that is not a `.rl`
  bundle) now fails with a typed, named refusal instead of the bare
  `io error: Not a directory`: a `.dump` source is recognised and the error
  names the import path (`relate pull` / `LOAD CSV`); any other regular file
  gets the format rule. (REL8-1745)
- `USE (system) SHOW INDEXES` (and `SHOW CONSTRAINTS`), and the string-literal
  `USE 'system'` spelling, are now rejected like `USE system` instead of
  running against the user database's catalog, as a live Neo4j rejects them
  ("not allowed on a system database").
- `range()` with a bound saturated by ±Infinity or an INTEGER limit that
  runs away from its end bound, such as `range(1, -Infinity)`, now returns
  `[]` instead of raising `integer out of range`. A non-empty range whose
  size exceeds INTEGER still raises it.
- `SHOW INDEXES` and `SHOW CONSTRAINTS` on a session already on the `system`
  namespace are now rejected like `USE system SHOW INDEXES`, instead of
  running, as a live Neo4j rejects them ("not allowed on a system database").
- A wrong-argument-count call to a function that also carries a shape rule now
  answers the arity rejection first, matching live Neo4j 2026.11.0: `RETURN
  length('a', 'b')` reports `InvalidNumberOfArguments: function requires one
  argument` (live: "Too many parameters for function 'length'") instead of the
  shape rule's `InvalidArgumentType: length() needs a path`. The shape-rule
  answer is unchanged for a call with the right count. (REL8-3114)
- Python: opening a store another process holds open now raises
  `relate.OperationalError` (kind `StorageError`, message `storage locked:
  <path>`) instead of the generic `relate.DatabaseError` fallback. (REL8-93)
- A hybrid-search `COMBINE` whose fused set exceeds the store's
  `concurrent-logical-workspace-limit` now fails with the typed
  `concurrent-logical-workspace-limit` error instead of running uncharged;
  results are unchanged whenever the charge fits (ADR-0463).
- `relate serve` on glibc (the Linux release assets) now returns the memory
  its large query buffers used once they are freed: eight concurrent clients
  no longer leave a served store at its high-water mark (1360 MB held after
  the load, against 668 MB). The mmap threshold is pinned at 128 KiB before
  the store opens; an operator-set `MALLOC_MMAP_THRESHOLD_` stands. The musl
  container image and other platforms are unchanged. (REL8-2067)
- Markdown vault key values (the property a label's filenames mirror —
  `name`, then `title`) round-trip as written: a value carrying
  characters the filename cannot (`:` in a title) no longer reads back
  — and checkpoints — as its sanitized filename spelling, and an
  unrelated write no longer rewrites untouched files whose key values
  carry such characters. The filename still derives from the value
  through the sanitizer (`Zenon: Girl of the 21st Century` →
  `Zenon_ Girl of the 21st Century.md`); only the property value
  keeps its original spelling. Values a normalization-insensitive copy
  tool left decomposed still heal to the engine's canonical NFC form.
- Python DB-API `Connection.close()` called from a non-owner thread no longer
  marks the connection closed after raising `ProgrammingError`
  (`kind="WrongThread"`), keeping the connection usable on its owning thread so
  the owner can continue querying and release the writer lease.
- Live read-only readers (`--read-only=live`, including MCP `read_cypher`) and
  concurrent queries no longer return transient incomplete projections (`null`
  `OPTIONAL MATCH` results or missing matches) on the first visibility of a
  newly interned relationship type, label, or property key, or across a
  follower gap reload.
- Python: a connection opened on a worker thread and still referenced when the interpreter exits no longer prints a Rust panic and an "Exception ignored in `Connection.__del__`" traceback during finalization; it is released silently (GH #1803).
- `--safe` no longer refuses `EXPLAIN` of an unbounded read (or of a
  label-less `CREATE`): `EXPLAIN` executes nothing, so safe mode's shape
  rules do not apply to it, over the CLI, MCP `read_cypher` and every other
  surface. `PROFILE`, which runs the statement, and a plain unbounded read
  stay refused. (#1813)
- The Linux CLI, the arm64 CLI and the Linux FFI library now run on glibc 2.34 systems such as Amazon Linux 2023 and RHEL 9: the geographic point distance no longer binds `hypot@GLIBC_2.35`, and the documented and release-gated glibc floor is 2.34 (GH #1812).
- Writes to nodes under a composite `NODE KEY` or `UNIQUE` constraint are
  much faster. An update of a property the constraint does not name no
  longer re-runs its uniqueness checks (160k nodes: an unrelated `SET`
  from 21-32 s to under a second), and a composite uniqueness probe
  verifies candidates without re-reading their properties (creating 160k
  composite-keyed nodes roughly twice as fast). Violations are refused
  as before.
- A `WHERE` predicate that holds a constant which must fail (a division by
  zero, an integer overflow, an out-of-range argument such as `left(s, -1)`,
  an invalid temporal literal, a wrong-type argument such as `reverse(1)`)
  now raises when its clause starts, even when no row would reach it, as
  Neo4j does. Before, `MATCH (n:Person {name:'nobody'}) WHERE 1 <= 1999 / 0
  RETURN n` answered no rows. A constant `false` conjunct decides the
  predicate in either operand order, so `WHERE 1/0 > 0 AND 1 > 2` answers no
  rows.
- `pull --from` and `push --to` no longer print a false "group/world-readable"
  warning when the credentials path is a pipe or descriptor (`/dev/stdin`,
  `/dev/fd/N`, process substitution); a regular group/world-readable file
  still warns. These paths pass the password to a subprocess without a file
  or the environment, and are now documented (Unix only; Windows has no
  descriptor path).
- A statement that writes, on a session that may not write (a read-only store or
  the READ access mode), is now refused with the access-mode error even when
  safe mode would also refuse its shape. `relate query --read-only --safe
  "CREATE (n)"` used to answer a `SafeModeViolation` syntax error and now
  answers `WriteOnReadOnlyAccessDatabase`, as `CREATE (n:X)` already did. A read
  shape safe mode refuses (an unbounded `MATCH ... RETURN`) is still a
  `SafeModeViolation`. `Connection::classify` runs nothing, so it no longer
  refuses a shape safe mode refuses to run: `CREATE (n)` classifies as a write.
- A call to a function that does not exist (`RETURN foo()`) now reports its
  position: `Error::span()` and `position()` are set, and the CLI envelope
  and the Bolt, HTTP, FFI and Python error details carry `line`, `column`
  and `offset`, as they already do for an undefined variable. The error
  text and class are unchanged.
- A markdown store now refuses a node that lacks its label's key (the property its file is named after) at the statement that creates it or clears the key. Before, the write committed and every later writable run failed at the checkpoint until the key was set. A store opened after this upgrade replaces the old implicit uniqueness constraint with a node key automatically.
- Python: `Connection.commit()`, `begin()`, `rollback()` and the memory and count introspection calls release the GIL during the engine call, so other threads and asyncio loops keep running while a transaction's WAL sync completes. Thread affinity is unchanged.
- A directory store whose `manifest.json` is missing while its snapshot parts remain is refused in every open mode with a storage error naming the missing manifest and the recovery (restore it, or remove the stray parts after checking `wal/`). It was read as empty, and the next writable open's orphan sweep then deleted every part.
- A parse error now reports its position as data, like any other located
  error: `Error::span()` and `position()` are set, and the CLI envelope and
  the Bolt, HTTP, FFI and Python error details carry `line`, `column` and
  `offset`. The CLI envelope keeps its `source` line, and the source excerpt
  and caret print once. An error at the end of the statement now points just
  past the last token instead of `line 0, col 0`, and no longer repeats that
  position in its text.
- `point()` map keys now follow Neo4j's case rule in the planner and the
  executor alike: `x`, `y`, `latitude` and `longitude` match exactly, so
  `point({X: 1, Y: 2})` is an `InvalidPoint` error at plan time, while `z`,
  `height`, `crs` and `srid` ignore case (`CRS: 'wgs-84'` and `Srid: 4326`
  were silently ignored before). A null `crs` or `srid` now gives a null
  point, and two spellings of one key are an error.
- Markdown vault loads now record inferred per-label key properties in the
  sidecar so implicit `NODE KEY` constraints enforce on first open and
  filenames stay stable across subsequent writes and checkpoints, and
  checkpoint-side key inference requires unique valid filename stems
  ([#1965](https://github.com/relatedb/relate/pull/1965)).
- Full-text phrase queries no longer match across the elements of a string
  list when stop words leave a position gap as wide as the gap between
  elements (an `english` phrase with 100 removed stop words used to match two
  separate tags). A `SEARCH ... SCORE AS s ... WHERE` predicate whose body
  binds a local variable named like the score alias no longer counts as a
  score read, and a bare map selector `n{s}` now reads the score instead of
  failing with `UndefinedVariable`.
- Aggregating and `DISTINCT` `WITH`/`RETURN` projections now resolve restated
  implicit-grouping expressions (including correlated pattern comprehensions)
  in `WHERE` and `ORDER BY` against the projected column instead of
  re-evaluating them against dropped pre-projection variables.
- A fulltext `prefix*` query reads only the terms that share the prefix: the
  index keeps a sorted term directory, built on the first prefix query, so an
  autocomplete lookup no longer scans the whole vocabulary. Hits and scores
  are unchanged. (#1971)
- Expression-form `shortestPath`, `allShortestPaths`, `length(shortestPath)`,
  and `EXISTS` pattern walks now short-circuit immediately on `null`-bound or
  mismatched node/relationship bindings instead of enumerating all trails on
  cyclic graphs.
- `relate serve --load SOURCE` now defaults `--database` to `:memory:`
  (ephemeral read-only open) when `--database` is omitted, matching
  `relate --load SOURCE` and `relate serve --help`.
- `relate extension install` from the signed first-party channel now admits
  `relate-codec/1` folder codec packages (such as `storage-codec-structured`)
  alongside MCP command packages (`2025-06-18`) instead of refusing them
  pre-download with a protocol mismatch.

### Security

- Promoted vector properties in wide-column Parquet checkpoints are capped at
  64 KiB per row across newly promoted vector columns in one part, bounding
  transient Arrow decode-batch vector child slot allocations to at most 64 MiB
  per batch. Existing shards declaring wider promoted vector columns (such as
  from v1.6.0) remain readable by scaling decode batch size proportionally, while
  shards exceeding the decoded envelope remain rejected pre-decode (ADR-0086, ADR-0818).

### Notes

- New `isa-baseline` CI lane: the bit kernel executes under qemu's x86-64
  baseline CPU model (SIGILL on any instruction above the baseline) and the
  NEON tier executes as an aarch64 cross-build under qemu's `cortex-a53`
  model. The lane runs in the release build image (digest-pinned in
  `scripts/baseline-env.sh`), because the runner image's glibc is an
  x86-64-v3 rebuild that would trap in `ld.so` at startup under the baseline
  model, and a differential canary proves the model both runs and traps. The
  release artifact also runs a query on the baseline model. The ELF-note
  check alone could not see a raised `target-cpu` or an ungated
  `target_feature` kernel.
- `relate import` hands the checkpoint writer its own per-bucket property-key statistics (ADR-0802), so the writer skips its schema decode pass: a 5.4M-node import uses about 20% less CPU time with an identical store. Other graphs, including the live engine, are unchanged.
- `relate import` allocates less per row when decoding spilled properties and serializing a checkpoint row's residual column (ranked-key sort, pre-sized property maps, a borrowed residual view); the stored checkpoint is unchanged.
- `publish-registries.yml` gained the AAR-only Central recovery dispatch
  (`maven-aar-only=true` with `maven=true`) — the arm ADR-0750's job
  comment promised but never built — and the Maven job's publisher
  scripts now come from the dispatching commit rather than the tag, so
  a publisher bug fixed on main reaches the re-publish of an older tag
  (ADR-0828). First exercised recovering the v1.6.0 Android AAR, whose
  jars were already on Central while the AAR was lost to a
  since-fixed publisher bug frozen in the tag's tree.
- CI gate policy (ADR-0831): the loadtest and query-latency compare lanes
  demote cross-CPU wall-clock breaches (ops/s, p99, latency p50) to
  warnings when the run's `cpu_model` differs from the frozen envelope's —
  the runner pool rotates EPYC SKUs under the one class label (2.2×
  ops/s spread on identical code). Correctness rows (errors, answers,
  db_hits, logical bytes, RSS) keep gating; the comparator default stays
  fail-closed.
- The checkpoint writes its planned Parquet shard files on a bounded worker pool (at most 8 threads; ADR-0844), and `GraphExport` now requires `Sync`. On a 5.4M-node Stack Overflow subset `relate import` drops from about 21 s to about 10 s wall time; peak memory rises by roughly 13%.
- A nested body (`CALL {}`, `COLLECT {}`, a query-bodied local function or
  procedure) no longer allocates a fresh empty scope or derives an unused
  `ORDER BY` parking prefix on every pass; roughly 3–4% off the per-call cost
  on the nested-body latency A/B. Most of the remaining per-pass overhead sits
  in the clause loop and projection classification.
- The engine graph now keeps exact property counts per entity kind: the row
  count and, per property key, how many rows carry a non-null value of each
  value shape. They move where a commit or a WAL replay applies its ops (so a
  rolled-back or conflicting transaction never touches them), are counted per
  slice on checkpoint load, are recounted when an aborted write window is
  undone, and are frozen into the checkpoint cut. Nothing reads them yet: the
  checkpoint writer's promoted-column choice (ADR-0864) still walks the rows;
  the writer change follows in its own PR. Write-path cost: instructions
  retired within +0.6% on create, set, remove and delete, and the fraud and
  identity loadtests within noise.
- The folder codec trait, its exchange types and the codec provider
  live in the leaf crate `relate-model`; the markdown codec moves out
  of `relate-storage` into its own crate, `relate-codec-markdown`, on
  that trait (a boundary rule keeps it to `relate-core`, `relate-model`
  and `relate-markdown`); the codec child bridge moves out of the CLI
  into `relate-codec-host`, shared by the CLI, Python and the C ABI.
- The memory-controls workload now runs on three fresh servers and reports the
  repeat with the least Processing Min (`repeat_processing_rss_min_bytes` lists
  every repeat), so one server whose allocator holds 10-30 MB more than its
  peers can no longer set the metric. The memory-controls envelope is
  re-frozen with it.
- A node's property vectors now clone at their policy capacity (exact stays
  exact, grown records stay on the reserved ladder), and ADR-0908 is
  accepted. No byte figure moves yet; the capacity-based charge follows in
  later slices.
- A node's property vectors are now charged to the graph memory account by
  their real allocated capacity (ADR-0908). A store restored from a
  checkpoint is accounted at its smaller exact-fit footprint instead of the
  reserved ladder, so the memory ceiling admits the headroom it actually
  has; live-built stores are unchanged.
- Engine: node labels now have their own dictionary with a typed
  `LabelId`, dense from 0 and read lock-free by index; relationship types
  and property keys follow in later slices (ADR-0900). The plan-time
  token seam is kind-aware (`Token<K>`). Internal: no behaviour, disk
  format or API change.
- Engine: relationship types now have their own dictionary with a typed
  `RelTypeId`, dense from 0 and read lock-free by index (ADR-0900); plan
  caching tracks rel-type changes independently of labels and keys.
  Internal: no behaviour, disk format or API change.
- Engine: property keys now have their own dictionary with a typed
  `PropKeyId`, and the old shared token interner and untyped `TokenId` are
  gone: labels, relationship types and keys can no longer be confused
  anywhere in the engine (ADR-0900). Internal: no behaviour, disk format or
  API change.

## [1.6.0] — 2026-12-07

### Added

- `SHOW DATABASES YIELD` now exposes Neo4j's verbose id and polled columns —
  `databaseID`, `serverID`, `lastCommittedTxn`, `replicationLag`,
  `currentPrimariesCount`, `currentSecondariesCount`,
  `requestedPrimariesCount` and `requestedSecondariesCount` — with the
  single-primary standalone values; a bare `SHOW DATABASES` keeps its thirteen
  default columns.
- `CypherValue` carries the UUID kind (ADR-0747): a UUID — `uuid()`'s
  result or a stored UUID property — now keeps its type across every
  surface instead of degrading to a string. The HTTP typed response tags
  it `{"$type":"UUID","_value":"<canonical hyphenated text>"}` where it
  tagged `STRING` before, and `columnTypes` stamps `UUID`. Python binds
  `uuid.UUID` parameters as the UUID kind (so they now compare equal to
  stored UUID properties) and returns `uuid.UUID` results; the C ABI
  gains the additive `RELATE_V_UUID` kind with `relate_value_string`
  serving the text, read by the Go/Java/JavaScript/Swift/.NET clients
  into their natural UUID types.
- `DEFINE PROCEDURE p() :: VOID { … }` (behind `RELATE_PREVIEW=local-callables`)
  declares a local procedure with no output, the same as omitting the output
  list.
- `new RelateDb` and `RelateDb.open` take an `options` object for the
  engine knobs other surfaces read from environment variables
  (`maxTraversalDepth`, `expressionMemoryLimit`, `expressionMemoBudget`,
  `logicalGraphSizeLimit`, `concurrentLogicalWorkspaceLimit`, `safeMode`).
  An unknown key or a value the engine refuses throws at the open.
- Android: the Java client now ships as `ai.relatedb:relate-android`, an AAR
  with 64-bit `arm64-v8a` and `x86_64` natives (16 KB page aligned, minimum
  API 26), published to Maven Central with every release. See
  `docs/api/java/spec.md`.
- `relate import --graph-type` installs a graph type derived from the import's
  headers: the id column is the key, every other property is typed and
  optional, and each relationship type gets a pattern. The imported store
  declares its model like a notebook-built one, refuses a mistyped value or a
  duplicate key afterwards, and the import costs the same time and memory as
  without the flag. Conflicting declarations of one label are a validation
  error naming both files.
- The WASM bundle ships `parseEnvelope` (`@relate/relate-wasm/envelope.js`):
  it parses an envelope's text without rounding 64-bit integers — an integer
  beyond ±(2^53 − 1) comes back as a `bigint`, small integers and floats stay
  `number`, as in the JavaScript client. `JSON.parse` on the same text
  still rounds.
- The structured plan document (`relate.plan/v1`: Python `consume().plan`, the
  C ABI and the clients over it, MCP) now carries the operator counter groups
  the CLI, HTTP and Bolt output already had, under an operator's `actual`, each
  only when that operator ran: `vector_scan` (`{matrix, value_scan}`, which path
  served a vector `SEARCH` — the packed matrix, or the value sweep it declined
  to), `expand_into` and `hash_join`. The Java client models them as
  `PlanVectorScan`, `PlanExpandInto` and `PlanHashJoin`.
- A binary vector companion for node vector indexes (ADR-0424, experimental,
  off unless `RELATE_VECTOR_COMPANION=on`): a vector `SEARCH` over a
  BINARY-quantized index estimates every vector's score from a derived 1-bit
  code and reranks the best candidates exactly, so returned scores are the
  exact scores while recall is approximate. `vector.default_search_expansion_factor`
  sets the rerank width. `PROFILE` reports the path as `VectorScanCompanion` (the
  `companion` count of `ClauseMetrics::vector_scan`) beside `VectorScanMatrix` and
  `VectorScanValue`, and the plan document (`relate.plan/v1`: Python, the C ABI
  and the clients, MCP) carries it as `actual.vector_scan.companion` (Java:
  `PlanVectorScan.companion`).
- Node client (`@relate/relate`): `Database#close()` and
  `Connection#close()` release a handle — `db.close()` is the one way a
  file store becomes reopenable in the same process, `conn.close()`
  rolls back an open transaction. Both idempotent; calls on closed
  handles throw `ClosedError`, and a synchronous call during an
  in-flight async query throws `SyncRefusalError` (both caught with
  `instanceof`, like Go's `ErrClosed`); a garbage-collected handle is
  closed by a finalizer as the safety net.
- Python: `Connection.memory_usage()` returns the engine's logical memory
  charge as a `relate.MemoryUsage(used, limit)` named tuple — the live
  graph and index bytes the logical graph size limit is enforced on, not
  process RSS (a vector payload is a 16-byte header plus its packed bytes).
- Rust API: `Connection::classify(cypher, params) -> Result<QueryResult>`
  (ADR-0773) — the access gate's classifier: the plan-derived query type,
  structured plan tree and plan-time notifications of the statement as
  sent, with parameters bound, never executed (a caller-typed `PROFILE`
  included).
- `relate query --classify "<statement>"` classifies each statement through
  `Connection::classify` (ADR-0773) instead of executing it — the plan-derived
  query type, structured plan tree and plan-time notifications of the
  statement as typed, rendered exactly like an `EXPLAIN` run's result. The
  machine modes (`json`, `jsonl`, `envelope`, `toon`) carry the
  classification as a new `queryType` key beside the plan on every
  plan-carrying result (`EXPLAIN`/`PROFILE` included); a `--classify` run of
  a `PROFILE`-prefixed write reports the write and leaves the graph
  untouched, and a statement that cannot be planned fails with the same text
  and exit code a plain run reports. The flag is scoped to the `query` verb:
  the bare path-first form rejects it as an unknown flag (exit 2).
- Statement classification without execution on every client surface
  (ADR-0773, ADR-0774): plan a statement **as sent** — parameters bound,
  nothing executed — and read the plan-derived query type, the structured
  plan and the plan-time notifications. A caller-typed `PROFILE`
  classifies as the statement it wraps and never runs; a syntax error
  echoes the caller's own statement (no injected `EXPLAIN` prefix),
  byte-identical to the plain run's report. New entry points:
  `relate_classify_params` (C ABI), `Connection.classify` and native
  `Database.classify` (Python), `RelateDb.classify` (WASM, its envelope
  carrying `queryType`), `classify` / `classifyAsync` (JavaScript),
  `Connection.classify` (Java), `Classify` / `ClassifyParams` (Go),
  `Connection.classify(_:_:)` (Swift) and `Classify` / `ClassifyAsync`
  (.NET).
- The wasm package's `RelateDb` exposes the connection's explicit
  transaction: `begin()`, `commit()`, and `rollback()` (ADR-0775).
  Statements between `begin()` and the end — including a whole
  `executeScript` — run inside it: they see their own uncommitted
  writes, nothing is durable until `commit()`, and `rollback()` (or
  dropping the handle, including `reset()`) discards them. `commit()`
  returns the store's bookmark (`relate:<n>`) or `undefined` when the
  transaction committed nothing. `BEGIN`/`COMMIT`/`ROLLBACK` remain
  Cypher parse errors — the methods are the surface, as on the Python
  package and the C ABI.
- `--load-csv-max-bytes SIZE` on the query session and `RELATE_LOAD_CSV_MAX_BYTES` everywhere: the per-file `LOAD CSV` byte cap (default 8 MiB, ADR-0081) is now raisable from the CLI and the environment, 1 byte through 64 MiB — previously only `OpenOptions.load_csv_max_bytes` could raise it, so a 9 MiB CSV could not be loaded except by splitting it.
- `VectorCoords::map_coords` maps a vector's coordinates to a `Vec<R>` with one
  family dispatch per vector (the collecting form of `iter`), and an internal
  early-exit walk beside it. `Database::open` of a store holding FLOAT32 vectors
  uses both, so the open path no longer pays the per-coordinate dispatch that
  the half-width vector families introduced: a 100k-vector open retires 1.013x
  the instructions of the build before those families (it had regressed to
  1.32x). The vector codec, search, and every durable format are unchanged.
- Relationship patterns accept the openCypher Unicode dash and
  arrowhead spellings exactly where the grammar admits them: `MATCH
  (a)-[r]–(b)` parses and runs, every position mixing the ASCII and
  Unicode spellings freely (`⟨–`, `<–`, `–[r]–⟩`), while arithmetic
  minus, unary minus, `-=` and list-slice negatives still reject a
  Unicode dash as `InvalidUnicodeCharacter`.
- `Connection::commit_cancellable(&CancelToken)`: a `commit` a clone of the token can stop from another thread. It reaches the commit-time property-existence re-check (the one commit step that scales with the data, run only by a transaction that wrote a violation), which rolls the transaction back and answers `Error::Cancelled`; the WAL flush is not interruptible.
- Fulltext queries (`SEARCH ... FULLTEXT INDEX`,
  `db.index.fulltext.queryNodes`, `db.index.fulltext.queryRelationships`) now
  support exact phrase terms (`"multi word"`, `field:"multi word"^2`) matching
  adjacent tokens within a single indexed field, preserving English stop-word
  position gaps and string-list element boundaries, and support backslash
  escaping of every Lucene query-syntax character (`+ - ! ( ) { } [ ] ^ " ~ * ?
  : \ /`) while keeping unquoted escaped multi-token words as ordinary OR
  terms. Syntax errors now name the exact offending character in backticks with
  an escape or quote hint (ADR-0805).
- Read-only and ephemeral opens (`--load`, `--read-only`, `serve --read-only`,
  `clone`, and `open_vfs`) now load never-bootstrapped markdown vaults directly
  into memory with zero disk mutations — no `.relate/`, `.relate.lock`,
  `.relate.writer`, or WAL files are created on the source directory
  (ADR-0807). Unbootstrapped vaults auto-detect from non-hidden `.md` files or
  committed ontology files (`ontology.yaml`, `ontology.json`, `relate.yaml`
  `markdown.ontology`); empty or non-markdown directories require explicit
  `--snapshot-format markdown`, and `--read-only=live` refuses unbootstrapped
  vaults.
- The WebAssembly package gains `RelateDb.setStatementTimeout(ms)`: a statement
  past its budget ends with a `query timed out` error and the database stays
  usable, so a host can stop one statement without terminating the worker. The
  deadline is checked as the engine works, so a statement ends at its next
  check, not mid-instruction.
- WASM: `execute(query, paramsJson, { readOnly: true })` runs one statement
  under the read access mode on a writable handle. A statement that would
  write is refused as an `error` in the envelope with no counters and no
  effect on the data, and the handle's mode is unchanged afterwards. An
  unknown option key is an error envelope (ADR-0816).

### Changed

- A vector is now stored as its packed buffer instead of one JSON number per
  coordinate: a family tag and the little-endian coordinate bytes as base64, in
  the WAL, the Parquet checkpoint and the JSON snapshot (ADR-0735). On a
  10,000 x 384 FLOAT32 store the checkpoint shrinks from 63 MB to 21 MB and the
  peak memory while opening drops from 306 MiB to 82 MiB (Parquet) and from 441
  MiB to 54 MiB (JSON). Stores written by earlier builds still open and are
  rewritten at the next checkpoint; the new format is refused by older
  binaries.
- Under a typed request content type (`application/vnd.neo4j.query` and
  its versioned family), payload shapes now match the Query API wire
  contract: `Integer`/`Float` and Vector coordinates must be JSON
  strings, a `Point` must be its EWKT string (the legacy
  `{coordinates, crs}` object no longer folds to a map), a `Vector`
  must carry its `coordinatesType`, and the non-finite Float spellings
  are exactly `Infinity`/`-Infinity`/`NaN` — anything else is a 400
  naming the parameter and tag. Plain `application/json` requests are
  unchanged.
- `CALL db.ontology.set` accepts a document whose `schema` URL names any
  released Ontology Graph Spec version at its canonical base — today
  1.0.0 and 1.1.0 (ADR-0744). An accepted older version is re-stamped:
  the stored canonical form, and the URI `db.ontology.get` returns, is
  always the latest one. Stored 1.0.0-URI documents open, render and
  `apply` like 1.1.0 documents; URLs at any other base — the retired
  draft line, unreleased versions — are refused exactly as before
  (the tolerant spellings of a released version's canonical URI, such
  as a missing `schema.json`, are accepted), and an older version's
  URI never revives its retired members.
- The C ABI's error shape gains a machine-readable `kind` field — the engine's binding kind (`"StorageError"`, `"SyntaxError"`, `"WriteConflict"`, …) — and every embedded client (JS, Java, Go, Swift, .NET) exposes it beside the classification, so a caller branches on the failure class without parsing the message.
- The embedded clients show the engine's own storage, locked and IO message text — naming the store their own process supplied — where they previously reported the fixed `internal error`; caught panic payloads keep the fixed text, and the remote surfaces (Bolt, HTTP) keep the genericized text (ADR-0745).
- `db.ontology.set`'s document engine is now the published
  `ontology-graph-spec` library (ADR-0744 §4) — the same decode,
  validation and canonical-form semantics Neo4j's own ontology
  procedures run. Generated constraint names and ids follow the
  library (`id_Person_key`, entry id `key_Person_id`); a relationship
  entry without a `type` is a validation error again; a `label` naming
  a different label than `labels.identifier` is carried; an explicit
  `false` shorthand flag is preserved in the stored form and an empty
  `labels` object omitted from it. Validation messages are the
  library's: a `null` inside a `custom` payload, an empty
  existence-constraint property list, a negative endpoint count and a
  `pattern`+`one_of` pair are now refused at validation.
- A range filter on an unindexed key whose bound is a parameter
  (`WHERE p.age > $min`) is now priced from the parameter's value and the
  key's observed minimum and maximum, instead of a fixed third of the
  label, so the planner picks the cheaper start for selective and
  unselective values alike. A cached plan priced from a value is
  re-checked on every hit and re-planned when a later value's selectivity
  falls in another factor-of-two bucket; a template that keeps moving
  settles after a bounded number of re-plans. `EXPLAIN` with parameters
  shows the same estimate the executed plan uses (ADR-0712).
- A FLOAT16 or BFLOAT16 vector now holds two bytes per coordinate in memory and
  in the durable form instead of four (ADR-0736): the value keeps its 16-bit
  family, the scan converts in place, and the packed `f32` search matrix
  declines such a vector rather than copy it back to four bytes. A store written
  by an earlier build, which kept these vectors as `f32`, still opens and
  narrows them exactly. FLOAT32 stays the stored type when no kind is declared
  until the recall gate of that ADR passes; declared kinds are never narrowed.
- `substring()`, `left()`, `right()` and string slicing are about 26×
  faster at long ASCII offsets: they no longer decode every character
  before the start index. Results are unchanged.
- A vector stored with no declared coordinate type now defaults to FLOAT16
  instead of FLOAT32 (ADR-0772): two bytes per coordinate in memory and in the
  stored form. A declared FLOAT32, FLOAT64 or integer coordinate type is never
  narrowed, and a coordinate outside the FLOAT16 range fails with the typed
  inexact-coordinate error rather than saturating. No query input changes today
  because every current producer names its coordinate type.
- A product carrying number literals now evaluates the way the reference
  engine does: the literals multiply together first and the other operand
  by their product last (ADR-0779). `WITH 0.0 AS x RETURN x * 1.0E308 * 10`
  answers `NaN` (was `0.0`), `x * 0.2 * 0.3` answers `0.006` for `x = 0.1`,
  an overflowing integer literal pair fails whatever it multiplies, and
  `duration('PT0S') * 1.0E308 * 10` is rejected. Sums, differences and
  quotients keep their written order.
- A map value now stores up to 16 entries in a fitted sorted vector instead
  of a `BTreeMap`, cutting the fixed memory cost of small maps: a list of
  500k one-key maps peaks near 230 MB instead of 625 MB. Rust code builds
  map values with `Value::map(..)`; `Value::Map` now holds `Arc<ValueMap>`.
- A BINARY-quantized vector index (the DDL default) is now served by the
  RaBitQ binary companion automatically: vector `SEARCH` keeps exact scores
  and recall@10 at or above 0.99 at the default rerank width, at a few
  percent of the stored vector memory; `RELATE_VECTOR_COMPANION=off` restores
  the exact scan (ADR-0780).
- Full-text SEARCH and the `db.index.fulltext.query*` procedures read
  the index's posting lists instead of walking every indexed document:
  a term no document holds, or one few documents hold, no longer costs
  a scan of the whole population, and repeated scans of one index inside
  a statement (growth rounds, combined sources, driven rows) stop
  re-scanning the population per row. Scores and results are unchanged.
- The over-limit refusal names the configured cap and the ways past it — `LOAD CSV file exceeds byte limit: the per-file cap is 8 MiB (8388608 bytes); split the file, raise it with --load-csv-max-bytes or RELATE_LOAD_CSV_MAX_BYTES (up to 64 MiB), or build a new store with relate import` — instead of stopping at `LOAD CSV file exceeds byte limit`.
- An out-of-range `OpenOptions.load_csv_max_bytes` fails the open naming the field (`invalid load_csv_max_bytes: must be between 1 and 67108864 bytes (64 MiB)`); a bad CSV root keeps the generic `LOAD CSV invalid configuration`.
- Full-text `SEARCH` and `db.index.fulltext.query*` now cache each fulltext
  index's inverted corpus at the graph level across statements with selective
  write-dirt invalidation (ADR-0781): after the first committed read warms an
  index, later queries over an unchanged index skip rebuilding the corpus so
  absent and rare terms answer in O(1)/O(df) end-to-end while unrelated writes
  keep cached corpora warm.
- The accepted Ontology Graph Spec version rises to 1.2.0 (from 1.1.0):
  documents stamped with the 1.2.0 canonical URI are now accepted by
  `db.ontology.set` and the vault's committed ontology file; older
  released versions (1.0.0, 1.1.0) stay accepted and re-stamped to 1.2.0
  at `set`; the `ontology.supported.version` capability row reads
  `1.2.0`; and every data-source mapping entry (node, relationship,
  query) carries a `custom` map of the same null-free payload the
  document-level `custom` takes. Delivered by the `ontology-graph-spec`
  0.14.3 bump under ADR-0810 — the read-range gate reads the
  released-version list from the library, so the ceiling follows the
  crate.
- `SHORTEST`, `ALL SHORTEST`, `ANY SHORTEST` and the counted selectors over a
  1-hop quantified path pattern with a group-level `WHERE`, between two
  bound or seekable endpoints, now run on the shortest-path route instead of
  falling back to the exhaustive walker, when the `WHERE` and the pattern's
  inner predicates are comparisons and boolean connectives over literals and
  properties (they cannot raise). Answers are unchanged; asymmetric
  predicates such as `u.age < v.age` are evaluated in the same
  `(head, tail)` orientation on every search direction. A `WHERE` that can
  raise (arithmetic, unary operators, functions, `IN`) and open-ended (fan)
  or same-node (loop) endpoints still use the walker, so errors surface
  exactly where they did.
- Default vector SEARCH on a BINARY-quantized index (the DDL default) is the
  standard overfetch scan again: the RaBitQ prune keeps the best
  `expansion x limit` rows by estimated score and reranks those exactly,
  nothing after. Returned scores stay exact; the id set is approximate, and
  recall is set by `vector.default_search_expansion_factor`, now floored at
  24 (the stored Neo4j default 3.0 is raised to the floor). On real Cohere
  Embed v3 (100,000 x 1024 and 1,000,000 x 1024, 200 held-out queries)
  recall@10 measured 1.000 at the floor and recall@20 1.000 with a 0.95
  per-query minimum;
  unstructured and degenerate data recall is lower, and raising the factor
  trades scan work for recall (ADR-0801).
- Opening a JSON-snapshot store now streams the rows into bounded install
  slices instead of materializing the parsed snapshot and the decoded rows
  over again (ADR-0555, ADR-0664). The transient memory an open holds beyond
  the snapshot's own bytes is a fixed slice budget rather than a multiple of
  the store: on a 7.2 MB checkpoint the real per-open transient drops from
  22.5 MB to 11.7 MB, and the memory a host needs while re-opening many
  tenant stores concurrently nearly halves (the ADR-0664 open-churn gate's
  ratio drops from ~2.0x to ~1.6x the held state). `Database::open_peak_transient_bytes`
  now reports the real budget — the snapshot text and the staged slices are
  charged to the open's transient tracker. The JSON write format is
  unchanged, byte for byte.
- Calls to expression-bodied local functions (`DEFINE FUNCTION f(x) = <expr>`)
  now expand into the calling expression instead of running as a subquery:
  up to 21× faster per call, and they no longer count against the
  nested-evaluation budget (ADR-0813). Query-bodied functions and local
  procedures are unchanged.
- `PROFILE` names the shortest-path route as a `MATCH` clause's rung when it
  answered the clause's `SHORTEST` evaluations: the plan table's details cell
  shows `[kernel shortest-route]` and the structured plan carries
  `KernelRung: "shortest-route"`, where it previously showed `walker`. A
  clause the route declined still shows `walker`.
- `SHORTEST`, `ALL SHORTEST`, `ANY SHORTEST` and the counted selectors over a
  1-hop quantified path pattern now run on the shortest-path route when an end
  is unbound, both ends are unbound, or one variable is repeated at both ends,
  where they previously fell back to the exhaustive walker. Answers are
  unchanged; rows without an `ORDER BY` may come back in a different order, as
  they always could.
- The `--logical-graph-size-limit` refusal now reads `capacity exceeded:
  used=U limit=L requested=R (raise --logical-graph-size-limit)`, naming
  the refused write's size and the flag; the earlier text stays a prefix.
  The top-level help states the cap refuses growing writes only.
- Wide-column Parquet checkpoints promote uniform vector properties
  `(coord, family, dim)` to typed Parquet `FixedSizeList` columns with
  primitive Arrow coordinate child arrays, instead of serializing them as
  base64-encoded packed buffers in the residual JSON column. Storage
  manifest version is bumped from 7 to 9 for single-file checkpoints and
  from 8 to 10 for multi-file wide format checkpoints, with automatic
  forward migration from v7/v8 stores on open (ADR-0818).
- The API docs now say how the two store forms share: a native directory store
  admits one writer plus read-only readers, while a `.rl` bundle admits one
  process at a time, so a read-only open beside a live writer fails with
  `storage locked: <path>`. Choose a directory store when a reader must run
  beside a long-lived writer.
- The static expression checks (operand type, coercion, temporal and
  boolean-operand mismatches, and the builtin call rules) now return their
  rejection as `Error::Located`, carrying the byte-range `Span` of the
  offending operand; the error text is unchanged. A Rust caller that
  matches `Error` variants directly reads `Error::unlocated()` first
  (ADR-0800).
- `db.ontology.apply`'s `skipped` column (under the `ontology` preview
  opt-in) now answers one map per skipped part — `element` (the ontology
  entry id), `property` (the property id, `null` for element-level
  reports), `kind` (`NOT_REPRESENTABLE_TYPE`, `NO_EQUIVALENT`,
  `EMPTY_ELEMENT` or `AMBIGUOUS_RELATIONSHIP_TYPE`) and `message` —
  instead of a list of message strings; the messages, their ordering and
  the apply semantics are unchanged (ADR-0826).
- Under the `ontology` preview opt-in, the `dbms.listCapabilities`
  row `ontology.supported.version` is renamed `ontology.supported_version`
  — the reference engine's final spelling of the entry, so ontology
  tooling reads the same name from either engine; the value (the
  highest accepted Ontology Graph Spec version) is unchanged
  (ADR-0741).

### Removed

- The packed `f32` vector matrix is deleted (ADR-0786). A `NONE`- or
  `SCALAR`-quantized vector index — and a `BINARY` one the RaBitQ companion
  declines — answers `SEARCH` with the exact `Value` scan, within about 1.4x
  of the deleted matrix's p50 while resident memory drops by the matrix's
  second copy of the vectors (about 404 MiB at 100,000 x 1024). `PROFILE` and
  the `relate.plan/v1` document report the vector-scan group as `{value_scan,
  companion}`; the `VectorScanMatrix` wire arg and the `matrix` plan key are
  gone. `RELATE_VECTOR_COMPANION=off` now selects the exact scan for every
  index.
- The companion's exact closing pass, its second population sweep, and the
  separation/rank-bound machinery — it cost about half the companion's time
  on real embeddings and the exact-top-k guarantee was not requested
  (ADR-0801; supersedes the default of ADR-0784).

### Fixed

- A list of points stored as a property now requires one CRS: a list
  mixing SRIDs — geographic beside cartesian, or 2D beside 3D within one
  family — fails with live Neo4j's `TypeError` (`Collections containing
  point values with different CRS can not be stored in properties.`)
  instead of silently storing. A mixed-CRS list is still a valid
  statement result, and a single point property is unaffected. A list
  mixing temporal types (for example a date beside a duration) is refused
  the same way, with the generic invalid-property-type error.
- A quantified path pattern whose inner `WHERE` reads a singleton declared
  later in the pattern (`(a)-[e]->(b) WHERE a.h > u.h` before `(u)`) no
  longer drops trails that are valid once that singleton is bound: the
  predicate is evaluated per iteration against the singleton's final
  binding, as Neo4j does. The fast pattern operators leave such a pattern
  to the per-row walker.
- A call to a local procedure (`DEFINE PROCEDURE`, behind
  `RELATE_PREVIEW=local-callables`) that ends a `CALL { … }` body is a unit
  subquery: its yielded names stay inside the subquery, so sibling subqueries
  may yield the same name and a yielded name no longer collides with an outer
  variable.
- `relate push` now writes to Neo4j 2026.04: every write batch used to be
  sent as `Content-Type: application/vnd.neo4j.query.v1.2`, which that
  server rejects with HTTP 415 (the UUID typed-JSON dialect only arrives
  with Neo4j 2026.07) — so `push` could not write to it at all while
  `pull` worked. Each batch is now sent at the lowest typed-JSON version
  that carries its values (base types as v1.0; a batch carrying a VECTOR
  as v1.1, Neo4j 2025.11; a UUID as v1.2, 2026.07), and a server that
  still rejects the dialect fails that batch loudly, naming the media
  type and the value type that gated it.
- Typed request parameters on `relate serve` bind the Cypher type their
  `$type` tag names instead of silently degrading: a temporal parameter
  (`Date`, `Time`, `LocalTime`, `LocalDateTime`, `OffsetDateTime`,
  `ZonedDateTime`, `Duration`) binds its temporal type (not its ISO
  STRING), a `UUID` parameter binds `UUID` (not STRING), and a `Vector`
  parameter honors its `coordinatesType` — `vector([1,2,3],3,INT8)`
  lands a `VECTOR` with INTEGER8 coordinates, not `LIST<FLOAT>`
  (ADR-0743). `relate push` into a served remote now keeps every pushed
  property's Cypher type, as its spec always claimed.
- A conditional whose arms disagree on what they do — one returns rows,
  another updates the graph or finishes, a third only reads — is now
  refused at plan time with
  `SyntaxError: IncompatibleConditionalQuery: conditional arms must either all return rows or all update the graph`,
  matching Neo4j's 42N3A. Same-class arms (all returning, all updating
  or `FINISH`, or all read-only such as two reading `CALL … YIELD`
  arms) compose as before, and a lone arm of any class still runs.
- A negative `SKIP`/`LIMIT` after a `SHOW … YIELD` is now rejected at compile
  time as a `SyntaxError`, and a non-string `SHOW DATABASE $name` parameter is
  an `ArgumentError`, matching Neo4j.
- Concurrent writable first opens of a store that still carries the legacy `.cypherlite.*` ownership markers serialize instead of failing spuriously: the loser of the adoption race now proceeds once the winner finishes (or fails with the typed `storage locked:` refusal), and no open reports the both-spellings hand repair for a shape a racing rename only appeared to leave behind.
- Opening a markdown vault no longer silently loads a file whose
  frontmatter does not parse as a body-only node (properties and links
  absent, invisible to every property-keyed query). The open now fails
  naming the vault file and the parse error with its line — the same
  fail-closed shape as the key-mismatch refusal (ADR-0746). A vault
  that opens is a vault whose every node is fully loaded; fix or remove
  a broken-frontmatter file to open a vault that carries one.
- `datetime('2024-02')` and `localdatetime('2024-02')` (year-and-month-only
  strings) parse as year and month — `2024-02-01T00:00:00Z` and
  `2024-02-01T00:00:00` — instead of reading the `-02` as a zone offset and
  defaulting the month to January (`2024-01-01T00:00:00-02:00`).
- Zoned `datetime` plus or minus a duration across a DST change now
  re-resolves the UTC offset in the value's zone instead of keeping the old
  one: the duration's month/day components move the wall clock civilly
  (same local time on the new day, at the zone's own offset there), and
  the sub-day components move the instant (the wall time follows the
  offset change). Values in offset-only zones (`Z`, `+01:00`, `GMT+03:00`)
  are unchanged.
- Procedure calls inside nested bodies are judged by their call site, as
  Neo4j judges them: a non-void `CALL` without `YIELD` inside a
  `CALL { … }` body, a `WHEN`/`ELSE` arm or an `EXISTS`/`COUNT`/`COLLECT`
  body now fails with the missing-`YIELD` error (42N25) instead of
  silently running — a nested body never inherits the standalone-call
  exemption, not even a naked `CALL { … }` as the whole statement — and
  a body stage followed by `NEXT` (its `UNION` arms included, in a
  `CALL { … }` body, a `WHEN` arm or an expression subquery alike) can no
  longer conclude with `CALL … YIELD` (the incomplete-query error, 42N71).
  A body's final stage keeps the lone-call leniency, and a void call
  without `YIELD` still concludes any stage.
- `CALL { … } IN TRANSACTIONS` bodies that both read and write the graph now run one execution per row, so each execution observes the writes of the earlier executions of its batch — matching Neo4j at every batch size. Previously a read inside the body saw either no other execution's writes (a read before the write) or later executions' writes too (a read after the write), depending on clause order; write-only bodies (bulk `CREATE`, the `MERGE` upsert, the scope-clause bulk delete) keep their one-pass-per-batch bulk path, and a body carrying a procedure call runs per row.
- A node or relationship pattern whose label expression nests a
  parenthesised conjunction under `&` — for example
  `MATCH (n:(City&Person)&City)` — no longer matches every node: the
  requirement was dropped entirely, so such a query returned the whole
  population instead of only the nodes carrying every label of the
  chain. The grouped spelling now plans and answers exactly like the
  flat `A&B&C` chain.
- A relationship pattern whose types are a conjunction — `[:A&B]` or
  the legacy `[:A:B]` — no longer matches every relationship: it
  answers no relationship, as the reference engine does.
- JSON and markdown checkpoints no longer degrade a stored UUID property
  to a STRING on disk: the property round-trips under a `uuid` tag, and
  a checkpoint whose content carries a UUID stamps `value_encoding: 4`
  (a store that old binary refuses closed at its gate rather than
  misreading — the WAL and Parquet paths already kept UUIDs). CLI
  table/CSV output renders UUID cells unquoted, and the Cypher literal
  form is `uuid('…')`.
- `linenumber()` and `file()` inside `LOAD CSV` now answer after a
  non-aggregating `WITH` (`WITH row RETURN linenumber()`), as Neo4j does, instead
  of returning `null`; an aggregating `WITH` still yields `null` (ADR-0731).
- A `LOAD CSV` row variable is visible to the later clauses of a `CALL () { … }` /
  `CALL (*) { … }` / `CALL (x) { … }` body; it was reported as undefined.
- `MATCH (n:L {p: v}) USING INDEX n:L(p)` is accepted: the pattern's inline property map
  (and an element-pattern `WHERE`) fulfils the index hint like a clause `WHERE`.
  It was rejected as an unfulfillable hint.
- An expression that starts with a parenthesised operand followed by a
  subtraction — for example `WITH 5 AS l2 RETURN (l2) - 3` or
  `(l2) - (avg(m))` — no longer fails with `expected -> or -`: the `-`
  was read as the start of a relationship pattern. It now evaluates as
  a subtraction; real patterns such as `WHERE (a)-[:R]->(b)` and
  `[(a)--(m) | m.x]` are unaffected.
- `WITH DISTINCT * WHERE …` (and `… ORDER BY … WHERE …`) after a
  `CALL … YIELD` no longer fails with `variable not defined`: the star
  projection now carries the yielded variables into the scope the
  subclauses see, exactly like `MATCH`/`UNWIND` variables. The same fix
  covers `MERGE`-bound variables (`MERGE (n:X) WITH DISTINCT * WHERE
  n.p …`) and `CALL { … }` subquery exports
  (`CALL { … RETURN x AS y } WITH DISTINCT * WHERE x …`), which were
  dropped from that scope the same way.
- `toFloat()`/`toFloatOrNull()` (and `toFloatList()` string elements) no
  longer fold a second leading sign into the parsed value:
  `toFloat('--1')` and `toFloat('+-1')` return null now, as in Neo4j,
  instead of `1.0`/`-1.0`.
- A temporal value on the right of `IN` is now the compile-time type
  mismatch (`IN requires a list, got a temporal value`) live Neo4j
  reports, instead of answering `false` — the temporal constructor
  family's declared result domain is never a list, so `1 IN
  date('2024-02-29')` and every constructor spelling reject during
  semantic analysis; list and null right operands keep their answers.
- A `localdatetime` or `localtime` string carrying an offset or zone is
  now a parse error instead of a silently dropped zone
  (`localdatetime('2024-02-29T10:15+02:00')`), matching the reference
  engine. A compact time's fraction tail must be a pure digit run.
- `relate pull` from a Neo4j 5.x source (default language Cypher 5) now
  copies node and relationship uniqueness constraints: the Cypher 5
  spellings of the `SHOW CONSTRAINTS` `type` column (`UNIQUENESS`,
  `RELATIONSHIP_UNIQUENESS`) parse to the same DDL as their Cypher 25
  renames instead of being skipped as unsupported kinds. The pulled store
  refuses duplicate keys again, and `relate push` from it derives its
  merge keys from those constraints instead of planning every row as
  `(unkeyed)`.
- The Linux native libraries the release ships — `librelate_ffi.so` in
  `@relate/relate-linux-x64`/`@relate/relate-linux-arm64`, and the same
  bytes in the Java natives and the NuGet package — and the
  `relate-linux-arm64` binary required glibc 2.39, above the documented
  2.35 floor, so the Node client and the arm64 CLI refused to load on
  Debian 12 and Ubuntu 22.04. Every Linux artifact now builds in the
  pinned baseline container and the release fails if any shipped
  glibc-linked Linux artifact exceeds the floor (#1138).
- A failed multi-statement run reported `"committed": 0` whenever an open
  `.begin` transaction was open, even when earlier statements had already
  committed (an autocommit statement or an earlier committed
  `.begin`…`.commit` block). The field now states the true durability
  partition: autocommit statements and committed blocks count, a block
  closed by `.rollback` counts none of its statements, and the statements
  of the still-open transaction — from its `.begin` on — are not durable.
  The stderr line partitions the same way:
  `3 completed (1 committed, 2 in the open transaction, not committed)`,
  with rolled-back slices reading `2 rolled back`.
- `EXISTS { … }` over a void procedure call now answers `true` and a
  `COUNT { … }` body counts the rows the call passed through, as Neo4j
  does: a body concluding in a void call (`CALL db.awaitIndexes()`) kept
  its rows dropped before — the fold read the terminal call's empty unit
  result (a statement-boundary fact) as the body's rows, so
  `RETURN EXISTS { CALL db.awaitIndexes() } AS e` answered `false` and
  `RETURN COUNT { MATCH (n) CALL db.awaitIndexes() } AS c` counted `0`.
  A lone void-call body now keeps its one unit row (`e = true`, `c = 1`)
  and a void call after other clauses keeps the driving rows
  (`c = <row count>`); a hand-built IR expression-subquery body with a
  write is now refused in `COUNT`/`COLLECT` too, with the planner's
  message.
- The `=~` operator's regular-expression class escapes are now ASCII, as
  in the Java dialect it documents, which changes the results of existing
  queries whose patterns use them: `\w` is `[a-zA-Z_0-9]`, `\s` is
  `[ \t\n\x0B\f\r]`, `\d` is `[0-9]`, and `\W`, `\S`, `\D` are their exact
  complements — so `'é' =~ '\\w+'` and `'\u00A0' =~ '\\s'` now answer
  `false` where they answered `true`. A pattern meant to match Unicode
  letters spells it as a property class, `'é' =~ '\\p{L}+'`, which is
  unchanged; `.`, negated classes, `\p{…}`, inline flags, `\b` and
  non-ASCII literals keep their Unicode behavior, as they have in the
  reference dialect. `string.regexReplace` compiles through the same seam
  and follows.
- `SET`/`REMOVE` of a label on a node reached through another variable
  after a `DELETE` already removed it (same statement) now raises
  `EntityNotFound` instead of silently applying; a label `SET` issued
  before the `DELETE`, and a property write on the deleted node, stay
  accepted as before.
- `ORDER BY`, `min()` and `max()` on `DURATION` values now rank by approximate
  length (the Cypher manual's fixed conversion: year = 365.2425 days, month =
  30.436875 days, day = 24h) instead of the internal `(months, days, nanos)`
  storage order. Duration equality and the always-null strict comparisons
  (`<`, `>`, `<=`, `>=`) are unchanged.
- `true OR zz` / `false AND zz` with an undefined variable `zz` is now
  rejected (`Variable 'zz' not defined`) instead of silently evaluating to
  `true`/`false` — this now matches a RETURN projection item, either
  operand order, and a quantifier's own predicate, the positions a prior
  fix for the `WHERE`-clause case didn't cover.
- A POSIX-looking bracket class in an `=~` pattern is now the literal set
  the Java dialect reads, which changes the results of existing queries
  that use the syntax: Java has no POSIX bracket classes, so
  `[[:alpha:]]` is a nested set of the characters `:`, `a`, `l`, `p`, `h`
  — `'A' =~ '[[:alpha:]]'` now answers `false` where it answered `true`,
  `':' =~ '[[:alpha:]]'` answers `true`, and a name with no POSIX meaning
  (`'b' =~ '[[:bogus:]]'`) is an ordinary literal set rather than a
  compile error. A pattern meant to match letters spells it as a range
  (`[a-zA-Z]`) or a property class (`\p{L}`). `string.regexReplace`
  compiles through the same seam and follows.
- A cancelled or timed-out query whose cost is a hub-heavy shortest-path
  search now returns within about a millisecond of the cancel instead of
  running up to half the search past it (ADR-0757).
- A `NEXT`-chain column beside an aggregate (`RETURN c0 - count(*)`) now
  errors with `AmbiguousAggregationExpression` unless repeated as a
  grouping key, matching Neo4j; Relate previously accepted it.
- WASM (and any small-stack embedder) no longer aborts with `Maximum call
  stack size exceeded` on deep variable-length traversals: the walk engine
  that serves them — a filtered or bound endpoint, `count(*)`, a bound path
  variable, quantified groups, the postfix quantifier, REPEATABLE ELEMENTS,
  predicate-filtered shortest routes — is now an explicit-stack machine,
  stack-safe at any depth the relationship count admits (Relate 1.5.0
  trapped at ~450 hops on the 16 MiB WebAssembly stack), with unchanged
  answers, row order and plans (ADR-0758).
- The calendar `…Of…` component accessors of a negative duration now read
  the truncated remainder of the stored component, matching Neo4j:
  `duration('P-10M').monthsOfYear` answers `-10` where it answered `2`,
  `duration('-P5M').quartersOfYear` answers `-1` (was `2`),
  `duration('-P5M').monthsOfQuarter` answers `-2` (was `1`), and
  `duration('-P20D').daysOfWeek` answers `-6` (was `1`). Positive
  durations and every other duration accessor read exactly as before.
- Zoned `datetime` literals whose wall clock occurs twice on a DST
  fall-back night now resolve at the earlier, pre-transition occurrence
  instead of erroring with `ambiguous datetime`
  (`datetime('2024-10-27T01:30[Europe/London]')` is
  `2024-10-27T01:30:00+01:00[Europe/London]`); an offset written beside
  the bracket still selects its own occurrence, and a spring-forward gap
  still shifts the clock forward
- `split('', '')` now returns `['']` — one empty part — instead of `[]`,
  matching Neo4j's split, which answers an empty input with one empty
  part whatever the separator shape (`split('', [''])` follows it); a
  null separator still returns null, and every non-empty input is
  unchanged.
- A chained `=~` is now the ordinary syntax error instead of silently
  answering a comparison nobody wrote: `RETURN 'abc' =~ 'a' =~ 'b' AS x`
  used to return `false` — the AND-folded chain
  `('abc' =~ 'a') AND ('a' =~ 'b')` — and
  `RETURN false ENDS WITH 0 =~ 'a' AS x` used to return `null`. Both now
  fail with `parse error: unexpected token "=~"`, the same rejection a
  doubled string predicate such as
  `RETURN 'abc' CONTAINS 'b' CONTAINS 'c' AS x` already reports, matching
  the reference parser (the grammar makes `=~` an advanced comparison
  operator alongside `CONTAINS`/`IN`, a single optional suffix that never
  chains). A single `=~`, the string predicates and the chainable simple
  comparisons (`1 < 2 < 3`) are unchanged, as is the simple-CASE
  `WHEN =~ <regex>` operand.
- `toString()` of a float now returns Java's `Double.toString` form, as
  Neo4j does: scientific notation when `|d| >= 1e7` or `|d| < 1e-3`
  (`toString(1.0E10)` is `"1.0E10"`, `toString(1.0E-4)` is `"1.0E-4"`,
  `toString(12345678.5)` is `"1.23456785E7"`), plain decimal in between.
  The coordinates in `toString(point(...))` follow the same rule, and so
  do `toStringOrNull()` and `toStringList()` elements. Bare float values,
  string concatenation and wire encodings are unchanged.
- Slicing a STRING with a range subscript is now a compile-time type error
  wherever the operand type is statically known (`'abc'[1..]` → error
  `InvalidArgumentType: subscript requires a list or map`), matching the
  reference server's list requirement; list slicing, the single-index form,
  and values whose type is only known per row are unchanged.
- An unbound variable inside a short-circuited boolean operand
  (`WHERE true OR zz9.name = 1`, `RETURN false AND zz9.x AS y`) is now
  the compile-time unbound-variable error instead of silently skipping
  the operand and answering rows, matching the reference engine — at
  every expression position, including projection items and their
  ORDER BY / SKIP / LIMIT, `UNWIND` sources, and
  `EXISTS`/`COUNT`/`COLLECT` subquery bodies.
- `keys()` over a runtime value outside the map, node and relationship
  family — a temporal, a point, a UUID, a vector, a byte array, a path, a
  projected scalar, a bound parameter — now raises the type error Neo4j
  raises, `Type mismatch: expected Map, Node or Relationship but was
  <Type>` naming the value's own type, instead of silently returning
  null. `keys(null)` still answers null, and maps, nodes and
  relationships keep listing their keys.
- A statement that deletes a node and then, in a later clause, deletes its
  remaining relationships — `MATCH (a)-[r]->(b) DELETE a DELETE r` — now
  succeeds, as in Neo4j: the `DeleteConnectedNode` check runs when the
  statement's writes close, not at the node delete. A node still related
  at that point fails with the same `ConstraintVerificationFailed:
  DeleteConnectedNode` error as before, and `DETACH DELETE` is unchanged.
- A large list carried unchanged in a `reduce` state is no longer re-walked on every step: the depth check measures it once per reduce, so `reduce(st = [big, 0], i IN range(1, 10000) | [st[0], st[1] + 1])` over a 100k-element list drops from 3.3 s to 20 ms and a 1M-element list stays near its own size instead of growing with the step count.
- `AND` and `OR` now stop once the left operand decides the result, so a
  guard on the left protects the right: `WITH 0 AS x RETURN x = 1 AND 1/x
  > 0` returns `false` instead of raising a division by zero, as on Neo4j
  (ADR-0761).
- A doubled `IS` in a pattern element (`[ IS IS !DIRECTED]`, `( IS IS !A)`)
  now parses: the first `IS` binds the element variable and the second
  introduces the label expression, the reading Neo4j gives the form. A
  doubled `IS` with nothing that can continue a label expression
  (`[ IS IS]`) still reads as the introducer plus a label named `IS`.
- An index hint Neo4j cannot serve is now refused at compile time with the
  unfulfillable-hint error, matching Neo4j: a `USING TEXT INDEX` hint whose
  predicate compares the property against a value known not to be a STRING
  (`n.age = 30`, `n.name IN ['Alice', null]`), and any index hint whose
  property occurs only under `XOR`. Hints reached through `AND`, `OR`, `NOT`
  and parentheses, and TEXT hints against strings or parameters, are
  unchanged.
- A temporal constructor call as a boolean-operator operand
  (`RETURN date('2024-02-29') OR true`) now rejects at compile time with
  `Type mismatch: expected Boolean but was Date`, as the reference
  server's semantic analysis does, instead of answering `true` when the
  absorbing-constant fold skipped the operand (or failing at runtime);
  a temporal value through a variable or a parameter keeps its runtime
  behavior.
- A quoted string-literal key in a map-literal expression (`RETURN
  {'a': 1}`) is now a syntax error instead of returning `{a: 1}`,
  matching Neo4j — a Cypher map key is a name (identifier, keyword, or
  backticked). Identifier, backticked and keyword keys are unchanged,
  as are pattern property maps (`CREATE (n {'a': 1})`). The vector
  index `OPTIONS` reference now spells the nested `indexConfig` keys
  backticked (`` `vector.dimensions` ``), the spelling the map-literal
  grammar accepts — a single-quoted nested key is a syntax error, as in
  Neo4j.
- A temporal literal naming second-of-minute 60 (`localtime('00:00:60')`,
  `datetime('2024-02-29T23:59:60')`) is now rejected with the reference
  engine's `Invalid value for SecondOfMinute (valid values 0 - 59): 60`
  instead of being decoded and kept as an invalid `:60` time.
- A present sub-second component field in a temporal map now replaces the
  base's sub-second part instead of adding to it, matching Neo4j:
  `datetime({epochMillis: 3, nanosecond: 2})` answers
  `1970-01-01T00:00:00.000000002Z` (was `.003000002Z`) and
  `datetime({epochMillis: 3, microsecond: 2})` answers `.000002Z` (was
  `.003002Z`) — the epoch instant contributes only its whole seconds once
  a group is named. The same replace rule now holds over an embedded
  temporal source, and a truncation keeps the sub-second groups its unit
  names (`{truncate: 'millisecond', microsecond: 5}` keeps the
  milliseconds) while a field at or above the unit replaces the whole
  part. With no sub-second field every value reads exactly as before.
- A query ending in a result-returning `CALL { … }` subquery call now fails
  with the incomplete-query error ("query must conclude with RETURN,
  FINISH, an update, or a unit subquery") instead of silently returning an
  empty result, matching Neo4j's conclusion rule; unit subquery calls,
  procedure calls, `CALL { … } IN TRANSACTIONS` conclusions, and every
  `CALL { … }` followed by another clause are unchanged.
- SET on a null entity no longer evaluates the item's right-hand side:
  `OPTIONAL MATCH (n:Person {name:'nobody'}) SET n.age = 1/0` now
  succeeds as a no-op (the whole right-hand side is skipped, matching
  Neo4j) instead of failing with `type error: / by zero`. The same skip
  covers the `+=` map form and the dynamic label/property-key payloads
  of SET and REMOVE, and a null-target item no longer fails while a
  sibling item in the same SET clause still applies. A present target
  evaluates the right-hand side exactly as before. A non-entity target
  of the map forms (`SET x = <map>` / `SET x += <map>`) now fails with
  the runtime type error, matching Neo4j's per-row rejection, instead
  of a syntax-class error.
- A SET/REMOVE label list (or a MERGE `ON CREATE`/`ON MATCH` item)
  carrying the `$any()` quantifier is now rejected at validation time
  regardless of rows, matching Neo4j's parse-time rejection — a
  zero-row `MATCH (n:NoSuch) SET n:$any([1])` now fails instead of
  silently passing, and a null-target row can no longer skip the
  rejection.
- A uniqueness (`IS UNIQUE` / key) constraint is now checked at each write
  that sets a constrained value, as in Neo4j, not only over the state the
  statement leaves: `CREATE (c:City {name: 'Paris'}) REMOVE c.name` over an
  existing `Paris` now fails with the usual `ConstraintValidationFailed`
  uniqueness error instead of succeeding, and so does a later `UNWIND` row
  duplicating an earlier row's write or a one-`SET` swap of two constrained
  values. A write whose duplicate an earlier clause already deleted or
  changed still succeeds.
- An invalid `percentileCont`/`percentileDisc` argument — a number
  outside [0, 1] — now raises the range rejection over an empty
  aggregation input too (keyless or keyed), instead of answering null;
  valid arguments, 0.0 and 1.0 included, keep the null answer.
- `duration.between` and `duration.inMonths` at a month end now count a
  month only when the end day of month has covered the start day, matching
  Neo4j: `duration.between(date('2024-01-31'), date('2024-02-29'))` is
  `P29D` (was `P1M`) and
  `duration.inMonths(date('2024-01-30'), date('2024-02-29'))` is `PT0S`
  (was `P1M`). Far-year (beyond ±262143) pairs decompose exactly as their
  chrono-range twins, and `inDays` over a datetime pair counts the whole
  days covered in the direction of travel on every path.
- `avg()` over floats now follows the reference engine's incremental
  average bit for bit instead of a divided sum — `avg([0.1, 0.2, 0.3])`
  returns 0.2, not 0.20000000000000004 — while all-integer samples keep
  the exact divided integer sum, durations and null-skipping are
  unchanged, and the pinned opposite-max-double pair keeps its 0.0
  (degenerate overflow shapes otherwise follow the reference engine,
  e.g. `avg([1e308, 1e308, -1e308])` is -Infinity). Grouped averages
  that merge parallel partial results carry the same last-digit order
  sensitivity `sum()` already has.
- `toInteger()` of a digit string in non-ASCII digits now converts like
  Neo4j: the digits are read the way the JDK reads them, so fullwidth
  `toInteger('１２٣')`, Arabic-Indic `toInteger('١٢٣')` and mixed-script
  runs answer the integer their digit values spell (`123`), in the
  exact-decimal step too (`toInteger('１２.５')` = 12, `toInteger('1e２')`
  = 100), and leading zeros still parse. Signs stay ASCII and a non-digit
  in any script (`'１x'`) is still null; `toFloat()` is unchanged.
- A property value whose range-index key exceeds Neo4j's 8175-byte cap
  (a string over 8164 UTF-8 bytes) now fails the statement when it lands
  on a property a range index or a uniqueness/key constraint covers,
  with the `ArgumentError` message naming the index and the computed
  size; the same value on a non-indexed property, or under a text index
  alone, still commits.
- Regular expressions in `=~` and `string.regexReplace` now accept the
  Java-dialect constructs they were rejecting: lookahead and lookbehind
  (`'a' =~ '(?=a)a'`, `'a' =~ 'a(?!b)'`), backreferences
  (`'aa' =~ '(a)\1'`), `\R` (any Unicode linebreak) and `\Q…\E`
  (literal quoting) — `\R` and the quote translated onto both engines,
  lookaround and backreference patterns compiled on a bounded
  backtracking engine whose budget refusal is a typed error
  (ADR-0763)
- A `NEXT` chain whose stage ends in `RETURN` no longer holds and copies
  every intermediate row: `RETURN a, c NEXT RETURN count(*)` over many
  node rows is no longer refused under the retained-rows cap where the
  equivalent `WITH` passes. The boundary now lowers to a `WITH`
  (ADR-0766), so `EXPLAIN` and `PROFILE` show one pipeline with no `Next`
  stage link for such a chain.
- An updating query without `RETURN` whose pipeline carries an in-query
  procedure call (`CALL db.ping() YIELD success CREATE (:Z)`) now returns
  no rows, matching the reference engine, instead of leaking the call's
  yielded columns and the update's bound variables as the statement
  result; queries concluding in the call itself, or with a `RETURN` after
  the update, are unchanged.
- A duration text with a repeated (`P1Y1Y`) or out-of-order (`P1D1Y`,
  `PT1S1M`) component, or a seconds fraction wider than the nanosecond
  resolution (`PT0.0000000001S`), is now rejected with the reference
  engine's `Text cannot be parsed to a Duration` instead of being
  summed, reordered, or silently truncated; every other malformed
  duration text answers the same message, a fractional
  datetime-style field followed by another field
  (`P2012-02-02T01.5:30`) is rejected like the numeral spelling's twin,
  and the mark-only `P.Y` no longer parses as a zero duration.
- MATCH patterns juxtaposing two node patterns after a quantified
  relationship (`(a)-[:R]-{0,1}(b) (c)`, the legacy `[:R*1..2]` alike),
  beside or inside a quantified path pattern, under a selector or a path
  mode, now fail with the reference engine's `Juxtaposition is currently
  only supported for quantified path patterns` instead of executing; the
  plain adjacent-node spelling moves to the same message, and the comma
  form and the legal node↔group, group↔group juxtapositions are
  unchanged.
- `SET n[expr] = v` / `REMOVE n[expr]` on a null entity now evaluates the
  dynamic property key, so a wrong-typed runtime key (e.g. an INTEGER or
  NULL) raises the property-key type error instead of being silently
  ignored; the right-hand side value stays skipped on a null target.
- An unknown function name or a builtin call with the wrong number of
  arguments is now refused when the statement compiles, even when no row
  ever evaluates the call (`MATCH (n:Nope) RETURN toInteger()` used to
  return no rows). A map projection over a value that is not a map, node
  or relationship (`'x'{}`) is now a type error instead of an empty map —
  at compile time when the target is a statically known non-map.
- MCP `read_cypher`/`write_cypher` and HTTP `READ` transactions: a syntax
  error in a gated statement now quotes the statement as sent, with the
  caret at the caller's own column — byte-identical to the CLI's error for
  the same statement — instead of quoting an `EXPLAIN`-prefixed text the
  caller never sent. Statements the wrapped `EXPLAIN` could never parse now
  classify correctly: `PROFILE <read>` is served by `read_cypher`,
  `PROFILE <write>` is refused as a write (and never executes), and a
  caller-typed `EXPLAIN` (`CYPHER 25 EXPLAIN …` included) classifies its
  inner statement.
- A standalone `CALL` on an empty store answers its result columns from
  the procedure's signature: `CALL db.labels()` on a fresh store returns
  `columns: ['label']` with no rows — Python `Cursor.description` lists
  the column instead of `None`, the CLI envelope prints the column list —
  matching the `YIELD … RETURN` spelling. An empty column list still
  means a void procedure, never "no rows yet" (#1194).
- An aggregate combined with a constant that has a property access —
  `count(*) * {a: 1}.a`, `count(*) * date('2024-01-01').year`,
  `count(*) * point({x: 1.0, y: 2.0}).x`, and arithmetic over one —
  is now accepted and answers the constant's value instead of the
  `non-aggregated expression must be a grouping key` rejection, exactly
  like the call and indexing shapes the check already admitted
  (`count(*) * size('abc')`, `count(*) * [1, 2][0]`); properties of
  real variables, and of parameters, keep rejecting as before.
- A `USING INDEX` hint on a variable whose pattern label is a disjunction —
  `MATCH (n:Movie|Genre) USING INDEX n:Movie(title) WHERE n.title = 'Heat'`
  — is no longer refused as unfulfillable: a pattern label disjunction now
  serves a hint on an arm's label, as Neo4j does, in the plain, RANGE and
  TEXT spellings. Hints whose label no arm carries, and a disjunctive label
  predicate in WHERE, are still refused.
- A usage error no longer suggests the rejected flag back as its own
  correction: `relate skill list --force` printed `Did you mean
  '--force'?` — the flag belongs to `skill install` and `skill remove`,
  so the exact rejected spelling is now silent, while near-miss
  corrections (`--forc` → `--force`) are unchanged.
- A temporal string carrying surrounding whitespace — `date(' 2024-02-29')`,
  `datetime('2024-02-29 ')`, `duration(' P1D')` — is now rejected with the
  reference engine's `Text cannot be parsed to a <Type>` instead of being
  silently trimmed and parsed, on every constructor family that takes a
  string (`date`, `datetime`, `localdatetime`, `time`, `localtime`,
  `duration`), on either side and on both; every other unparseable temporal
  text answers the same per-kind message (previously `cannot parse date
  '…'` and siblings, with `datetime('junk')` misnaming itself a
  localdatetime), while canonical spellings, map/component forms and
  interior whitespace behave exactly as before.
- Two wrongly-accepted date spellings now reject with the same message,
  matching the reference engine: a second leading sign character before
  the year (`date('++2024-01-01')` answered `2024-01-01`,
  `date('+-2024-01-01')` answered `-2024-01-01`) is not a year, and a
  fourth dash field (`date('2024-01-01-05')` answered `2024-01-01`,
  dropping the field) has no slot — the same three-field rule the
  duration grammar's date half carries; the single-sign spellings
  (`+2024-01-01`, `-2024-01-01`, `+10000-01-01`) and the three-field
  forms keep parsing.
- CREATE and MERGE patterns juxtaposing two node patterns (`CREATE (a)
  (b)`, `MERGE (a) (b)` — the pair at the pattern's head, tail or
  middle, the named-path spelling, a parenthesized unquantified group's
  body as the whole pattern) now fail with the reference engine's
  `Juxtaposition is currently only supported for quantified path
  patterns` instead of being accepted and silently executing; the
  comma-separated forms (`CREATE (a), (b)`) and every legal write
  spelling are unchanged.
- A seconds fraction wider than nine digits — the nanosecond
  resolution's documented maximum — in a temporal string literal is now
  rejected with the reference engine's per-type text (`Text cannot be
  parsed to a LocalDateTime`, … to a DateTime, … to a Time, … to a
  LocalTime) instead of being silently truncated to the nanosecond tier;
  every spelling answers it — both datetime kinds in any zone form, both
  time kinds in colon and compact spellings, the decimal comma — and a
  tenth digit rejects even when it names no more value (the budget
  counts digits, not value), while nine-digit-or-fewer fractions keep
  parsing. The rejection answers the kind's own parse-fault class — the
  `SyntaxError` a literal reports at the query level, the class every
  other unparseable temporal text of that kind carries; the duration
  text's own fraction budget keeps its `ArgumentError` class.
- Closed dynamic unions mixing `NOT NULL` and bottom-type members (`x IS
  :: INTEGER NOT NULL | NOTHING`) now parse and answer like their
  non-bottom members, matching the reference engine — the bottom type
  holds no values at all, not even null, so every spelling that
  simplifies to it (CIP-100: `NOTHING`, `NOTHING NOT NULL`, `NULL NOT
  NULL`) is exempt from the all-or-none `NOT NULL` rule of closed
  unions. An `ANY<...>` bracket component's members now splice into the
  outer union's component list flat (the CIP-100 flattening, done at
  parse), so the bracket spelling and the bare spelling of one type
  parse the same — `ANY<STRING NOT NULL> | INTEGER` is the mixed
  spelling it always denoted.
- A path pattern juxtaposed inside a pattern comprehension (`RETURN
  [p = (a)(b) | p]` — the pair at the body's head, in a longer run of
  bare nodes, anonymous, mid-body, or joined at a shared boundary
  variable, a `WHERE`-committed body alike) now fails at parse time with
  a positioned `JuxtaposedNodePatterns` syntax error at the `(` of the
  second element, matching the reference engine's `Invalid input '('`,
  instead of parsing and failing later in the lowered nested query with
  the unpositioned planner juxtaposition message; the legal
  comprehension bodies — a single path pattern, a parenthesized group,
  the `shortestPath()` wrapper, and juxtaposition beside a parenthesized
  quantified path pattern — are unchanged.
- A map-form SET (`SET n = <expr>` / `SET n += <expr>`, MERGE's
  `ON CREATE`/`ON MATCH SET` included) whose right-hand side can never be
  a map is now rejected at compile time, matching Neo4j: `Type mismatch:
  expected to be MAP, NODE or RELATIONSHIP but was 'INTEGER'` for a
  literal-typed source such as `1/0` or `'x'`, and `... but was 'ANY'`
  for a property read off a node or relationship (`SET n = h.lbl`).
  Previously these failed only at runtime, or silently did nothing when
  the target was null. Sources that can be a map (parameters, map
  variables, `properties(m)`, map projections) are unaffected.
- An aggregate nested inside another aggregate now rejects at compile time
  wherever the nesting hides — through a `CASE` arm, through a scalar
  wrapper's arguments (`size(collect(sum(x)))`), and inside a `CALL { … }`
  subquery body or a UNION arm beyond the head — with the same
  "aggregation functions cannot be nested" error the direct spelling
  raises, instead of silently answering `null` or `0`.
- `avg()` over `DURATION` values keeps the days/seconds split of its
  inputs, matching the reference engine: `avg([duration('P1D'),
  duration('PT36H')])` now answers `P1DT6H` (was `PT30H`), and
  `avg([duration('PT24H')])` answers `P1D`. `sum()` over durations and
  duration `*`/`/` are unchanged.
- `datetime('2024-02-29T10:15[UTC]')` keeps its bracketed zone id —
  rendering `2024-02-29T10:15:00Z[UTC]` — instead of collapsing it to the
  offset (`2024-02-29T10:15:00Z`), matching the reference engine; the
  whole `UTC`/`GMT`-prefixed family (`[UTC]`, `[GMT]`, `[UTC+03:00]`, …,
  and the map constructor's `timezone: 'UTC'`) renders, compares and
  travels as a named zone — so such a value never equals the `Z` it
  prints beside, and crosses Bolt as a DateTimeZoneId with its zone id; a mixed-case spelling
  canonicalizes (`utc` is `UTC`, `gmt+3` is `GMT+03:00`)
- A label predicate with a parenthesised label expression inside an INSERT
  property map — `MATCH (n1:Person) INSERT (c:Person {active: n1:(Movie)})`
  and the `n1:Movie&(Person)` spelling — now parses and runs as the
  reference engine answers it, instead of failing with the
  pattern-position `Invalid input '('`; the flat predicate INSERT always
  accepted and every CREATE spelling are unchanged. INSERT still rejects
  the grouping in a pattern's own label/type specs, and the check no
  longer misfires on an earlier clause's or a nested subquery body's
  grouped specs (a `CALL () { CREATE (c:(A&B)) INSERT (m:Person) }` body
  used to fail the same way).
- A `time` key holding `null` in the `datetime` map constructor now raises
  the reference engine's `ArgumentError` `Cannot construct time from:
  NO_VALUE` instead of being ignored: `datetime({date: date('2024-02-29'),
  time: null})` no longer answers `2024-02-29T00:00:00Z`, and the epoch
  and timezone-only map forms (`datetime({epochSeconds: 0, time: null})`,
  `datetime({time: null, timezone: '+01:00'})`) no longer answer an
  instant or the current time. An absent `time` key, the other null
  components, a map of nulls only, and the `localdatetime`/`time`/
  `localtime` constructors are unchanged, and `duration({days: null})`
  keeps its `At least one temporal unit must be specified.` rejection.
- The temporal `truncate` builtins (`date`, `localdatetime`, `datetime`,
  `localtime`, `time`) now accept exactly Neo4j's unit names, spelled
  case-sensitively: `'nanosecond'`, case variants such as `'Year'` or
  `'weekyear'`, and unknown names fail with
  `UnsupportedTemporalUnit: Unsupported unit: <name>` (GQLSTATUS
  `50N00`), matching Neo4j. Previously `'nanosecond'` truncated to the
  value itself, case variants were accepted, and unknown names failed
  with `type error: unknown truncate unit`. The supported units —
  `millennium`, `century`, `decade`, `year`, `weekYear`, `quarter`,
  `month`, `week`, `day`, `hour`, `minute`, `second`, `millisecond`,
  `microsecond` — behave as before.
- Temporal-returning builtin calls outside the constructor spellings —
  the clock spellings (`date.realtime()`, `datetime.transaction()`),
  `duration.between()` and its `in*` siblings, `datetime.fromepoch()`,
  `<kind>.truncate()` — now reject at compile time in boolean positions
  (`RETURN date.realtime() OR true` is `Type mismatch: expected Boolean
  but was Date`) and on the right of `IN` (`IN requires a list, got a
  temporal value`), as the reference server's semantic analysis does,
  instead of the absorbing-constant fold skipping the operand and
  answering `true`; a temporal value through a variable or a parameter
  keeps its runtime behavior.
- A temporal string with an unsigned year of five or more digits is now
  rejected, matching the reference engine: `date('10000-01-01')` fails
  with `Text cannot be parsed to a Date` (was `+10000-01-01`), and
  `localdatetime`/`datetime` strings with an unsigned far year fail with
  their own kind's text. A year past 9999 is written with its sign
  (`date('+10000-01-01')`); four-digit years are unchanged.
- `DATETIME` and `LOCAL DATETIME` arithmetic with a duration of more than
  about 292 years expressed in seconds (or other sub-day units) now
  returns the result instead of `temporal value out of range`, matching
  the reference engine: `datetime('2024-02-29T10:15:30+02:00') +
  duration({seconds: -63800000000})` is `0002-06-03T12:02:10+02:00`.
  Results past the supported datetime range still error.
- `toUpper`, `toLower`, `upper` and `lower` now reject an argument that is
  statically known not to be a string — a literal or a constant
  expression such as `1`, `true`, `['a']` or `1 + 2` — at compile time,
  matching Neo4j: `Type mismatch: expected String but was Integer`, a
  syntax error. Previously the call was checked only when a row reached
  it, so a statement over an empty match (`MATCH (n:Nope) RETURN
  toUpper(1)`) silently returned no rows, and an evaluated call raised a
  runtime type error. Arguments whose type only the data decides
  (properties, variables, parameters) keep the runtime type error.
  `char_length()`'s compile-time rejection, and the `=~` operand and
  temporal-pattern rejections, now render the same sentence with the
  type spelled `Integer` rather than `INTEGER`.
- `time` and `localtime` string arguments carrying the ISO 8601 `T`
  designator (`time('T101530')`, `localtime('T10:15')`) now parse, as the
  reference engine admits them; `localtime('T10:15')` returns `10:15` and
  `time('T101530')` returns `10:15:30Z`
- `duration * <float>` and `duration / <float>` now match the reference
  engine bit-for-bit: each stored component scales as one `double` and
  folds through the reference's per-component cascade, so a large factor
  no longer rounds the nanosecond total
  (`duration('PT1H') * 1.0E15` is now exactly `PT1000000000000000H`) and
  fractional results reproduce the reference's last-nanosecond rounding.
- `datetime('2024-02-29T10:15[GMT+2]')` and
  `datetime('2024-02-29T10:15[UTC+02:00]')` — a `GMT`/`UTC` zone prefix
  carrying an offset tail — are rejected with the reference engine's
  `SyntaxError` instead of being silently read as the offset `+02:00`;
  the bare prefix (`[UTC]`, `[GMT]`), IANA regions and written offsets
  are unchanged
- The temporal `truncate` builtins (`date`, `localdatetime`, `datetime`,
  `localtime`, `time`) now reject a null value argument with
  `ProcedureError: Invalid call signature for Truncate`
  (`Neo.ClientError.Procedure.ProcedureCallFailed`, GQLSTATUS `42001`),
  matching Neo4j. Previously `<kind>.truncate(unit, null)` returned
  `null`.
- A list comprehension in a boolean position — a `WHERE` predicate root
  (`MATCH (n:Person) WHERE [x IN n.tags | 1] RETURN n.name`), a
  `NOT`/`AND`/`OR`/`XOR` operand, or `allReduce()`'s predicate — now
  rejects at compile time with the reference server's `SyntaxError`
  ("Coercion of list to boolean is not allowed. Please use
  `NOT isEmpty(...)` instead.") instead of being silently accepted and
  coerced per row; a list predicate whose type is only known per row (a
  variable, a parameter, a property read) keeps its runtime behavior.
- `duration.between`, `duration.inSeconds` and `duration.inDays` over a
  `time` and a `datetime` now read the time on the datetime's date at its
  own offset and answer the instant difference:
  `duration.between(time('10:00Z'), datetime('1999-12-31T23:59:59-05:00'))`
  is `PT18H59M59S`, not `PT-5H-1S`.
- An aggregate in a MATCH `WHERE` beside a quantified path pattern is now a
  compile-time `InvalidAggregation` error, matching the reference engine,
  instead of a deferred execution error (or a silent empty result on an
  empty graph) — e.g. `MATCH (:Genre)-[:IN_GENRE*2]-(n:Person) WHERE
  (count(*) > 1) OR true RETURN n.name`
- Unary `-` on a temporal value is now the typed mismatch the reference
  engine reports (`Type mismatch: expected Float or Integer but was
  <Kind>`) instead of returning a negated duration: `RETURN
  -duration('P1D')` fails at compile time for the temporal-returning
  builtin spellings (a duration, and the other temporal kinds alike) and
  per row for dynamically typed operands (a variable, a bound parameter,
  a subscript). Binary `duration - duration`, unary `+duration('P1D')`,
  and negation on numbers are unchanged.
- A property `SET`/`REMOVE` (or any property read) on an `UNWIND`/`FOR`
  variable whose list literal's elements are all one statically-known
  non-map kind — `UNWIND [1] AS t SET t.x = 1`, `FOR t IN ['a'] SET t.x = 1` —
  is now rejected at compile time (`InvalidArgumentType: property access
  on a non-map value`), matching the reference engine, instead of being
  silently accepted when no row reaches the write. Map, null, temporal
  and dynamically-typed sources are unchanged.
- The temporal `truncate` builtins' unit-vs-kind rejections carry the
  reference engine's error codes and messages: a time-granularity unit on
  `date.truncate` — and on a date-only value under
  `datetime`/`localdatetime.truncate` — fails with GQLSTATUS `22G05` and
  live's messages (`Unit too small for truncation: <Unit>`, `Cannot
  truncate <value> to date time with a time based unit.`), a
  date-granularity unit other than `day` on `time`/`localtime.truncate`
  with `22000` (`Unit is too large to be used for truncation`) — each
  still the `TypeError` class — instead of the engine's own one-message
  `truncation unit is not supported for this temporal kind` rejection.
- A temporal string with an unsigned year of fewer than four digits is
  now rejected, matching the reference engine: `date('999-01-01')`
  fails with `Text cannot be parsed to a Date` (was `0999-01-01`), and
  the `localdatetime`/`datetime` strings fail with their own kind's
  text. Years 0000-9999 are four digits; a year outside that range
  keeps its sign (`+10000-01-01`), and the signed short spelling
  (`+999-01-01`) still parses.
- A `+`-prefixed month or day field in a date string is now rejected
  (`date('2024-+1-01')` was read as 2024-01-01), matching the reference
  engine; unsigned month and day fields of any digit count are
  unchanged.
- `duration.between` and its per-unit forms over two `datetime` values
  now decompose the pair on the start's local timeline instead of its
  UTC instants, matching the reference engine on DST-crossing and
  offset-shifted pairs:
  `duration.between(datetime('2026-09-25T12:00:00+02:00[Europe/Stockholm]'), datetime('2026-11-25T12:00:00+01:00[Europe/Stockholm]'))`
  is `P2M`, not `P2MT1H`, and `duration.inDays` across a spring-forward
  day counts the wall day (`P1D`, not `PT0S`). A pair in one of the
  tz-database's single-word zones (`[CET]`, `[EET]`, …) now decomposes
  at that calendar too, where it kept the start's stored offset:
  `duration.between(datetime('2026-09-25T12:00:00[CET]'), datetime('2026-11-25T12:00:00[CET]'))`
  is `P2M`, not `P2MT1H`.
- A `SET`/`REMOVE` label on a target that is statically known not to be a
  node — `WITH 1 AS x SET x:Foo`, `UNWIND [42] AS x SET x:Foo`, a list or
  map literal, a relationship or path binding — now rejects at compile
  time (`SET labels() requires a node` / `REMOVE labels requires a node`),
  matching the reference engine, instead of being silently accepted when
  no row reaches the write. A target whose type only a row decides (a
  mixed or map-element `UNWIND`, a dynamic source, a parameter) now fails
  with the reference's runtime type error naming the found value —
  `type error: Expected to find a node but found Long(1) instead` —
  instead of a syntax-class message. A null target still skips the item.
- The builtins whose statically-known wrong-typed argument the reference
  engine refuses during semantic analysis are now refused before running,
  with the reference's own sentence — `Type mismatch: expected <Expected>
  but was <Actual>`, a syntax error: the trim family, `split`,
  `left`/`right`/`substring`, `replace`'s string positions, `normalize`'s
  input, `size`, `abs`/`sign`/`sqrt`/`ceil`/`floor`/`round`, `head`/`tail`,
  `labels`/`startNode`/`endNode`/`nodes`/`relationships`,
  `toInteger`/`toBoolean` (everything but a list) and `isEmpty` — and the
  argument shapes beyond the literal: a pattern-bound entity (`toUpper(r)`,
  `labels(n)`), a variable carrying a statically-known kind (`WITH 1 AS x
  RETURN toUpper(x)`, an `UNWIND` element), another call's declared return
  (`toUpper(date())`), and a bound parameter (`toUpper($p)` with p = 1,
  the sentence naming the parameter). Previously every one of those
  failed per row — or, over an empty match, silently returned no rows.
  Arguments whose type only a row decides (a property read, a
  runtime-typed variable, a parameter-driven `UNWIND`) keep the runtime
  type error, as does `reverse(1)` and `toUpper(timestamp())`, which the
  reference engine also answers only at runtime.
- Shortest-path patterns whose relationships carry a predicate answer in search time instead of falling back to per-trail enumeration: `-[r:R WHERE ...]->{m,n}` and a relationship property map ride the search's per-relationship admission, and a `none(...)`/`all(...)` fold over `relationships(p)` beside `shortestPath()`/`allShortestPaths()` lowers into the same admission (ADR-0776). On a 300-node braided chain with a 200-hop bound, a predicate that skips nothing took 43.5 s and now answers in under a millisecond, and a cut that leaves no route is proven by search exhaustion (12.2 s → sub-millisecond). Answers are unchanged.
- The temporal string constructors accept the lowercase date-time
  separator and zone designator, matching the reference engine:
  `localdatetime('2024-02-29t10:15')` and `datetime('2024-02-29T10:15z')`
  now parse (the values render in the uppercase spellings), as do the
  compact bodies and the numeric offsets beside a lowercase separator.
  A trailing tail after the zone designator (`time('10:15Zjunk')`) is
  now rejected instead of silently accepted.
- A temporal string in the week or week-date form whose unsigned year
  is not four digits is now rejected, matching the reference engine:
  `date('10000-W01')` and `date('10000W011')` fail with `Text cannot
  be parsed to a Date` (was `+10000-01-03`), `date('999-W01')` fails
  too (was `0998-12-31`), and the `localdatetime`/`datetime` week
  bodies fail with their own kind's text. Four-digit week years parse
  as before, and a year outside 0000-9999 keeps its sign
  (`+10000-W01`).
- Negative week years now parse as the reference engine parses them:
  `date('-0001-W01')` answers `-0001-01-04` and `date('-999-W01')`
  answers `-1000-12-29` (both were `Text cannot be parsed to a Date`
  — the week reader's split dropped the leading sign before the year
  parse could see it).
- The week tail's shape is validated as the reference engine validates
  it: a week of one or two digits plus an optional one-digit
  day-of-week. A three-digit dashed week (`2026-W011`, was silently
  read as week 11), a two-digit day (`2026-W01-01`), a four-digit
  compact tail (`2026W0101`), a dangling separator (`2026-W01-`) and
  a third field (`2026-W01-1-2`) are now rejections — each was either
  silently accepted (the malformed day became Monday, later fields
  were dropped) or misread. The one-digit week (`2026W1`) keeps
  parsing, as the reference engine accepts it.
- A day-of-week outside 1-7 in a week-date string (`2026-W1-8`,
  `2026W010`) is now rejected instead of silently wrapped through the
  weekday map (day 8 read as Monday, day 0 as Sunday); the reference
  engine rejects the same shapes with its invalid-argument error. A
  signed week field (`2026W+1`, which the integer parse alone would
  have admitted as week 1) is rejected too, matching the reference.
- A temporal string with a signed year of more than nine digits is now
  rejected, matching the reference engine: `date('+1000000000-01-01')`
  fails with `Text cannot be parsed to a Date` (was
  `+1000000000-01-01`), and `localdatetime`/`datetime` strings with a
  far signed year fail with their own kind's text. A signed year is
  the expanded spelling — the sign plus one to nine digits, a width
  rule, not a value rule: the zero-padded `+0999999999-01-01` (ten
  digits, value in range) rejects too. The nine-digit years
  (`date('+999999999-01-01')`, the far-year range the engine supports),
  the expanded forms (`date('+10000-01-01')`) and the signed short
  spellings (`date('+999-01-01')`) are unchanged.
- The week-date spellings read their year through the same rule,
  matching the reference engine: `date('+0000002024-W01-1')` (ten
  signed digits, was `2024-01-01`) and `date('999-W01')` (an unsigned
  short year, was a year-999 week date) now fail with the same text,
  while the signed short `date('+999-W01-1')` keeps parsing — week one
  of an ISO year can begin the previous December
  (`0998-12-31`).
- `duration.between` and its per-unit forms over a `date` or
  `localdatetime` paired with a zoned `datetime` now step the zoned
  side's local timeline, in either argument order, matching the
  reference engine:
  `duration.between(localdatetime('2026-03-28T01:00'), datetime('2026-03-30T04:00[Europe/Stockholm]'))`
  is `P2DT3H`, not `P2DT2H`, and
  `duration.between(date('2026-03-28'), datetime('2026-03-29T04:00[CET]'))`
  is `P1DT3H`, not `P1DT4H`. A naive side inside a DST gap now answers
  a duration instead of an error, and a two-`datetime` pair whose month
  step lands in a DST gap counts its days from the shifted clock
  (`P2MT23H30M`, not `P2M1DT30M`).
- A `WHERE` predicate or boolean operand whose type is known before
  execution but can never be a boolean is now a compile-time error,
  matching the reference engine, even when no row reaches it:
  `WHERE size(n.name)` and `WHERE toInteger(x)` fail with
  `Type mismatch: expected Boolean but was Integer`, and arithmetic
  over a null or a property read names the operator's possible types
  (`WHERE null * 2`: `… but was Float, Integer or Duration`). A zero-row
  `MATCH` used to hide these and answer no rows. Comparisons
  (`WHERE size(n.name) > 0`) and operands whose type only a row decides
  (`WHERE n.name`, `WHERE n.x + 1`) are unchanged.
- An aggregate combined with a property access on a client parameter —
  `count(*) * $p.x`, `count(*) * date($d).year`, chained parameter
  properties, and aggregating `ORDER BY`/`WHERE` subclauses — is now
  accepted and evaluated instead of failing with
  `non-aggregated expression must be a grouping key`; properties whose
  target reads a row variable stay rejected.
- A variable imported through `CALL (x) { ... }` is an outer value inside the
  body, so a quantified-path predicate may read it instead of failing with
  `NonLocalGroupVariableReference`.
- Python: a `date`, `localdatetime` or `datetime` with a year outside
  `1..=9999` (far years such as `+10000-01-01`, year 0, negative years) no
  longer raises `ValueError: year … is out of range`; it arrives as the
  engine's canonical ISO string.
- `datetime('2024-02-29T10:15[+02:00]')` and the other bracketed
  numeric-offset spellings (`[-05:00]`, `[+02]`, `[+0200]`, with or
  without a written offset beside the bracket) are rejected with the
  reference engine's `SyntaxError` instead of being read as the offset;
  `time('10:15[+02:00]')` answers the unparseable-text rejection, and a
  bracket not closed exactly once at the end of the text (`[UTC`,
  `[UTC]]`) is rejected as unparseable text. `[Z]`,
  `[UTC]`, IANA regions, written offsets and the map constructor's
  `timezone: '+02:00'` are unchanged.
- A week-date string's day of week outside 1..=7 (`date('2026W010')`,
  `date('2026-W01-8')`, and the `localdatetime`/`datetime` week bodies) now
  fails with the map constructors' `Invalid value for DayOfWeek (valid values
  1 - 7): N` rejection, as the reference engine does, instead of the
  unparseable-text rejection.
- Negating a float zero through a variable, parameter, property or
  parenthesized expression (`WITH 0.0 AS z RETURN -z`, `RETURN -(0.0)`)
  now answers `0.0`, as the reference engine does: unary minus is a
  subtraction from zero. A minus written on the literal (`-0.0`) still
  spells negative zero.
- A NaN duration component (a zero duration scaled by an infinite factor,
  e.g. `duration('PT0S') * 1.0E308 * 10`) is rejected with the reference
  text `Invalid value for duration, will cause overflow. Value was NaN`,
  and an overflowing integer literal pair in a product fails ahead of the
  other operand's own failure.
- A temporal string in the compact week-date form (a day-of-week
  digit present) carrying a signed year is now rejected, matching the
  reference engine's week grammar, which rejects the sign on that
  spelling entirely (live-verified against a local Neo4j Enterprise
  2026.10.2 instance: `date('+2026W011')`, `date('-0001W011')`,
  `date('+10000W011')` and `date('+2015W011')` all answer its
  unparseable-text rejection there, and the far week-alone
  `date('+10000W01')` answers `+10000-01-03`): `date('+2026W011')`
  and `date('-0001W011')` fail with `Text cannot be parsed to a Date`
  (was the week's date, e.g. `2025-12-29`), and the
  `localdatetime`/`datetime` week bodies fail with their own kind's
  text. The sibling spellings keep the sign as before: the dashed
  form (`+2024-W01-1`, `-0001-W01`) and the compact week-alone form
  (`+0999W01`, `-0001W01`, `+10000W01`), and every unsigned week
  spelling is unchanged.
- A `datetime` string that names its zone — `Z` designator, numeric
  offset, or bracketed zone — now names a time part too:
  `datetime('2024-02-29Z')` and its lowercase twin answer
  `Text cannot be parsed to a DateTime` (aligning with the reference
  engine), where they parsed as midnight in the named zone; the same
  rule rejects a zone beside an empty time part
  (`datetime('2024-02-29TZ')`), and the zone-less date-only body keeps
  its UTC-midnight reading
- A temporal string with whitespace against the date-time designator or the
  zone tail — `localdatetime('2024-02-29 T10:15')`,
  `datetime('2024-02-29T 10:15Z')`, `datetime('2024-02-29 Z')`,
  `datetime('2024-02-29 +01:00')`, `datetime('2024-02-29 [Europe/Stockholm]')`
  — is now rejected with the reference engine's `Text cannot be parsed to a
  <Type>` instead of being silently trimmed and parsed, on both datetime
  kinds, either separator case, before and after the designator and against
  the zone designator, a numeric offset or a bracketed zone name; canonical
  spellings, field-interior whitespace (`date('2024- 02-29')`,
  `localtime('12: 00')`) and the surrounding-whitespace rejection of the
  earlier fix are unchanged.
- A distinct `UNION` inside a `COUNT { … }` subquery whose branches all
  omit `RETURN` is now judged branch-by-branch by the conclusion rule
  the reference engine applies: a branch ending in a procedure call
  without `YIELD` is a legal conclusion (contributing its one unit row),
  while a branch ending in `MATCH`, `WITH`, `UNWIND` or `USE` is
  rejected with the reference's message naming the clause (`Query
  cannot conclude with MATCH (must be a RETURN clause, a FINISH clause,
  an update clause, a unit subquery call, or a procedure call with no
  YIELD)`). Previously every such `UNION` was rejected wholesale with
  `a distinct UNION requires an explicit RETURN in every branch`, which
  also refused the void-call branches the reference accepts:
  `RETURN COUNT { CALL db.awaitIndexes() UNION CALL db.awaitIndexes() } AS c`
  now answers `2`. `UNION ALL` bodies and `EXISTS { … }` bodies are
  unchanged.
- A product that regroups around a negated number constant now answers
  the reference engine's value: `WITH 0.1 AS x RETURN x * -(0.2) * 0.3
  * 2` answers `-0.012` instead of `-0.012000000000000002` — a
  rewritten product chain is re-folded, so the negation joins the
  constant product (ADR-0782).
- `EXISTS { … }` / `COUNT { … }` bodies ending in a FINISH-equivalent query
  (a final `NEXT` stage or a `WHEN` arm concluding without `RETURN`) and
  UNIONs mixing a void-call arm with other RETURN-omitting arms are now
  rejected at compile time, as in the reference engine; `SHOW DATABASES` /
  `SHOW CURRENT USER` inside any nested body is the 51N28 off-system
  rejection.
- A boolean position whose operand only a binding, an argument or an
  arithmetic pair decides is now a compile-time error, matching the
  reference engine: `WITH 1 AS x WHERE x`, `WHERE head([1])` and
  `WHERE coalesce(1, 2)` fail with `Type mismatch: expected Boolean but
  was Integer`, `WHERE n.x - n.y` names the full union (`Float,
  Integer, Duration, Date, Time, LocalTime, LocalDateTime or DateTime`),
  `WHERE 'a' * 2` answers the operand error (`expected Float, Integer
  or Duration but was String`), `MATCH (n) WHERE n` names `Node`, and a
  pattern element's `WHERE`, a comprehension's or quantifier's inner
  `WHERE`, a `CASE WHEN` and a standalone `WHEN` read the same rules. A
  zero-argument `keys()` answers its arity rejection (`Insufficient
  parameters for function 'keys'`) instead of the boolean coercion. A
  zero-row `MATCH` used to hide all of these; aggregate operands beside
  absorbing constants (`count(*) OR true`) and per-row operands keep
  their answers.
- `reduce(s = [], x IN xs | s + [x])` no longer copies the accumulated list
  on every element: appending to a list accumulator in a `reduce` is now
  linear in the element count instead of quadratic. String appends are
  unchanged.
- A projection item that does not depend on the row — a list or map built from
  constants and parameters, such as `[x IN range(1, 512) | 'a' + toString(x)]`
  carried through `WITH` or `RETURN` — is now evaluated once per statement run
  and shared by every row (ADR-0768), instead of being rebuilt per row. A
  statement that carried such a list across hundreds of thousands of rows was
  refused at the per-allocation expression cap or used gigabytes of memory; it
  now runs in constant memory. Aggregate items, `WHERE` predicates, `UNWIND`
  sources and `ORDER BY` keys still evaluate per row.
- A vector index dropped and re-created on the same label and property
  with another dimension uses its binary companion again instead of
  silently running the exact scan, and a cancelled or timed-out statement
  that is building the companion stops at the next chunk boundary.
- Vector SEARCH on a BINARY-quantized index (the DDL default) now returns the
  exact top-k up to the RaBitQ estimator's stated error on every distribution:
  the companion rescored every row whose upper bound reaches the window
  instead of capping the rerank, so unstructured data degrades toward the
  exact scan rather than silently dropping neighbours. Returned scores stay
  exact, and `vector.default_search_expansion_factor` must now be positive
  and at most 1000 (ADR-0784).
- A temporal string in the year-month (`±YYYY-MM`), dashed ordinal
  (`±YYYY-DDD`), quarter (`±YYYYQn`) or year-alone (`±YYYY`) spelling
  now parses ISO 8601's expanded year at any width — a sign plus one
  to nine digits, zero-padding read as its value — on `date`,
  `localdatetime` and `datetime` bodies alike, years past chrono's
  range included (live-verified against a local Neo4j Enterprise
  2026.10.2 instance: `date('+10000-01')` answers +10000-01-01,
  `date('-216-366')` -0216-12-31, `date('-0123-01')` -0123-01-01, the
  far `date('+999999999-01')` +999999999-01-01 and
  `localdatetime('+10000-01T00:00')` +10000-01-01T00:00 there, where
  each answered `Text cannot be parsed to a Date`). The compact
  spellings now refuse their sign the way the compact week-date form
  already does: a signed digit run reads as the year-alone spelling's
  expanded year (`date('+2016366')` answers +2016366-01-01 and
  `date('+202401')` +202401-01-01 there, where this engine read the
  ordinal day 2016-12-31 and the compact year-month 2024-01-01), and
  the unsigned compact forms are unchanged. A negative year past
  chrono's range also renders at its own width:
  `toString(date('-300000-01-01'))` is `-300000-01-01`, no longer
  zero-padded to nine digits behind the sign.
- An aggregate in a projection item's boolean operand is now typed at
  compile time, matching the reference engine, instead of answering the
  absorbing-constant fold: `RETURN count(*) OR true` fails with
  `Type mismatch: expected Boolean but was Integer`, `sum`/`avg` name
  the `Float, Integer or Duration` union, `percentileDisc` `Float or
  Integer`, `stDev`/`percentileCont` `Float`, and `collect(n) OR true`
  answers the list coercion sentence. The typing carries through a
  `WITH` binding (`WITH count(*) AS c WHERE c OR true`) and subquery
  bodies; `min`/`max` keep their answers, and aggregate placements in
  `WHERE` keep the aggregation error. A statically-known list in a
  boolean position now answers one sentence however it arrived —
  `Coercion of list to boolean is not allowed. Please use
  `NOT isEmpty(...)` instead.` — where a builtin call (`WHERE tail([1])`,
  `WHERE keys(n)`) previously answered `invalid coercion. Cannot coerce
  LIST to BOOLEAN.`. The `tail`, `size`, `char_length` and `nullIf`
  arity rejections answer the reference's direction-split sentences —
  `Insufficient parameters for function 'tail'` / `Too many parameters
  for function 'nullIf'`, the canonical spelling however the name was
  written — where they previously answered `function requires one
  argument` / `nullif() requires two arguments`.
- Arithmetic operands are typed at compile time wherever they are
  written: `WITH 'a' AS s RETURN s * 2` (and `-`, `/`, `%`, `^`, in a
  projection, `SET` value, comprehension or `CASE` branch) is a
  `Type mismatch` syntax error even when no row reaches it, ahead of
  any run-time failure such as an overflowing literal pair.
- `duration / n` divides each duration component (as the reference
  engine does) instead of multiplying by the reciprocal:
  `duration('PT0.000000049S') / 49` is `PT0.000000001S`, not `PT0S`. A
  float zero divisor is no longer a division by zero of its own.
- A scaled duration component out of range reports `Can not multiply
  duration P1M with Double(Infinity) without causing overflow.` (or
  `divide`, naming the factor) instead of `temporal value out of range`.
- A temporal string with whitespace between its fields — after a `-` or
  `:` separator, after a time kind's leading `T`, inside an offset or a
  fraction — is now rejected as `Text cannot be parsed to a <Type>` on
  `date`, `time`, `localtime`, `localdatetime` and `datetime`, as the
  reference engine does (`time('T 12:00')`, `time('12: 00')`,
  `date('2024- 02-29')` and `datetime('2024-02-29T12:00+02: 00')` used
  to parse or answer an offset error). Whitespace-free spellings are
  unchanged.
- Duration overflows report the reference engine's text and class (an
  `ArgumentError`, not a type error): a duration that cannot be stored
  names its lanes (`Invalid value for duration, will cause overflow.
  Value was months=…, days=…, seconds=…, nanos=…`, or the field pair the
  map and ISO spellings read); a float or divisor lane that is NaN or past
  the `long` range names the double (`Value was Infinity`,
  `Value was 1.0E20`) instead of `Can not multiply|divide duration … with
  Double(…)`; `duration + duration` and `duration - duration` past a lane
  report `Can not add|subtract duration … without causing overflow.`
- `duration * integer` multiplies each duration component exactly instead
  of through a `double`: `duration('PT0.000000001S') * 9007199254740993`
  keeps its last nanosecond (`PT2501H59M59.254740993S`). A float map folds
  its seconds as the reference does (`duration({seconds: 2.3})` is
  `PT2.299999999S`).
- A list element and a projection item's aggregate are typed at compile
  time as operands: `WITH ['a'] AS l RETURN l[0] * 2`,
  `RETURN ['a'][5] * 2` and `RETURN collect(1) * 2` are `Type mismatch`
  syntax errors (naming `String` or `List<Integer>`) instead of a
  run-time type error or `null`, and `RETURN [1][0] OR true` is the
  boolean-position mismatch.
- `ALL` after `RETURN` or `WITH` is a variable when no return item can
  follow it, as in Neo4j: `WITH 1 AS all RETURN all`,
  `SHOW CONSTRAINTS YIELD name AS all … RETURN all, unique` and
  `RETURN all, 2 AS b` parse and run instead of failing with a syntax
  error. `RETURN ALL 1`, `all(x IN … WHERE …)` and `count(ALL x)` are
  unchanged (ADR-0792).
- A UNION arm of the form `CALL (*) { … } RETURN *` inside a `WHEN` branch
  or an `EXISTS`/`COUNT`/`COLLECT` body no longer fails with `UNION
  requires same columns`; the star expands only the names the arm itself
  introduces.
- CREATE/MERGE visibility across the 1,024-row batching boundary: a clause
  that reads the graph after a writing clause in the same statement now
  sees every write of that clause, not only the batches streamed so far —
  `UNWIND range(0,1024) AS x CREATE (e:P {x:x,y:0}) MERGE (:P {x:e.x+1,y:0})`
  creates one node per distinct x (1,026) instead of duplicating the
  boundary key (1,027, or a NODE KEY constraint violation). Readers over
  streams without pending writes (an `UNWIND` feed into `MERGE`) keep the
  same streaming behavior.
- A `WITH` that only maps rows (a pass-through, constant or computed items,
  `WITH *`, a `WHERE`) after `UNWIND range(…)` or another generator now
  streams its rows to the next clause instead of holding its whole output,
  so `UNWIND range(1, 6000000) AS a WITH a, 1 AS b RETURN count(*)` answers
  instead of failing at the 256 MB single-value limit.
- Arithmetic over a `LOAD CSV` field is a compile-time type error, as in
  Neo4j: `LOAD CSV WITH HEADERS FROM $url AS row RETURN 1 / row.field` and
  `LOAD CSV FROM $url AS row RETURN 1 / row[0]` fail with `Type mismatch:
  expected Float or Integer but was String` before any row is read, instead
  of a run-time type error on the first row. `toInteger(row.field) / 2` and
  `row.field + 1` (string concatenation) are unchanged.
- `OPTIONAL CALL` of a void local procedure raises the redundant-procedure notification (`03N61`, naming the procedure) instead of the unit-subquery one (`03N62`): the call's origin is carried as a typed fact from the local-callables rewrite to the notification pass. An `OPTIONAL CALL { … }` over a real unit subquery still raises `03N62`.
- An explicit transaction checks property-existence constraints
  (`REQUIRE x.prop IS NOT NULL`) when it commits, as Neo4j does, instead of
  at each statement: a write that leaves the property missing succeeds
  inside the open transaction, later statements see it and can repair it,
  and the commit fails — rolling the transaction back — only if a violation
  remains. Auto-commit statements, uniqueness, key, type and label
  constraints still check at the statement (ADR-0797).
- `db.ontology.apply()` now applies ontologies whose relationships reference
  property-less nodes (or nodes whose properties are all unrepresentable,
  with no implied labels) instead of failing with `SyntaxError: implies
  in-situ reference must name a declared node type`. The dropped nodes remain
  reported in `skipped`, and relationships targeting them emit plain
  label-only endpoints that still enforce source and target label
  constraints.
- The commit-time existence re-check of an explicit transaction (ADR-0797) is bounded by the connection's statement timeout (`Error::TimedOut`) and its id list is charged to the workspace budget, so a large label can no longer hold a commit and its memory unbounded.
- `point.withinBBox` answers `null` when an argument is not a point — a string, a number, a list or a map, in any of the three slots — as Neo4j does, instead of raising a type error. A stored value that cannot be a point (a string property, a missing one) now simply fails the predicate, with and without a POINT index.
- `LOAD CSV` fails on a quoted field that is still open when the file ends, as Neo4j does (`Missing end quote at position <n>`, the character position of the opening quote). It used to read the rest of the file as one field and load the row; a write statement over such a file now rolls back instead of loading the folded row. Closed quotes, `""` escapes and multi-line quoted fields are unchanged.
- `relate run` no longer silently drops riders placed before the verb. A pre-verb `--read-only` used to run the extension WRITABLE — the fence vanished with no error — and a pre-verb `-d PATH` was ignored, the run landing in `:memory:` (a `-c` statement was dropped the same way). All three now exit 2 at parse, before anything opens: the store flag's error names its post-verb home (`relate run <name> --database PATH`), and the access flag or a query refuses with the shared message — the mount offers no read-only mode (its host owns the store and opens it writable).
- The same rule now covers every lifecycle verb whose grammar takes `--database` after the verb — `serve`, `info`, `import`, `pull`, `push`: a pre-verb `-d`/`--database` sighting is the redirect naming that verb's post-verb spelling (`relate -d ./mydb info` used to drop the path and then fail with `info requires --database`, about a database the user did pass), and on `pull`/`push` a pre-verb `--read-only` or query is the shared refusal — a dropped `--read-only pull` used to leave the pull writing into its target. The store-less verbs (`clone`, `extension`, `agent-context`) are unchanged, and the verbs that run no store and no statement (`skill`, `upgrade`, `telemetry`, `feedback`, `agent-feedback`) accept a rider as inert.
- An explicit `-d :memory:` before the verb now counts as a given store sighting instead of being indistinguishable from the default.
- `SHORTEST k`, `SHORTEST k GROUPS` and `ANY k` between a node and itself
  no longer hang when no closed trail runs through the node (for example a
  node attached to a dense part of the graph by a single relationship); the
  query returns at once, and when a closed trail does exist the search starts
  at its length.
- The HTTP Query API v2 CORS preflight now allows `DELETE`
  (`Access-Control-Allow-Methods: GET, POST, DELETE, OPTIONS`), so a browser
  from an allowlisted origin can roll back an open transaction.
- A process forked after a store had loaded in parallel no longer hangs in its
  first `connect`: the load pool forgets worker senders inherited from the
  parent and spawns its own (e.g. Python `multiprocessing` with `fork`).
- A Python writable `connect(...)` + `close()` with nothing committed no longer
  rewrites a single-file `.rl` store: `close()` takes the close-path checkpoint
  shape and writes no byte when nothing is pending over the published snapshot
  (ADR-0646). `flush()` and `reset()` still always checkpoint.
- A hop bound above the 2000 ceiling is rejected with `lower the path bound to <the resolved limit> or less` instead of advising `--max-traversal-depth`, which no value can use to admit it (#1133).
- `relate push` no longer stops with `a SHOW CONSTRAINTS row is missing list column "properties"` on a store whose graph type declares relationship endpoints: the endpoint constraints carry no properties, are not merge keys, and are now skipped, so the push plans as it does without them.
- Arrow vector export no longer silently rounds an integer coordinate that
  does not survive the `i64` to `f64` widening (past 2^53) under a FLOAT64
  vector column: the write now fails with the typed inexact-coordinate
  error, matching FLOAT16/BFLOAT16/FLOAT32, instead of writing a different
  value.
- Opening a folder that holds files but no store of any release (a folder of markdown notes, a folder with only a `.txt`) now fails with `<path> holds files but is not a relate store; …`, naming `--snapshot-format markdown` and a new directory as the ways forward, instead of the misleading `ambiguous legacy storage role … explicit offline migration required`. A directory holding store data from an older release keeps the migration wording.
- `EXPLAIN`/`PROFILE` of a label-less `MATCH (n)` driven by a `SEARCH`
  clause no longer reports the spurious `AllNodesScan` notification —
  the scan starts from the index, so the add-a-label remedy changed
  nothing in cost (gh#1136).
- MCP `write_cypher` now returns the rows of a statement ending in `RETURN`
  (`CREATE (n:X {k: 1}) RETURN n.k AS k` answers `rows: [{"k": 1}]`) beside
  the mutation counters under `stats`, instead of reporting the returned
  column with no rows (ADR-0819).
- A statement whose `CALL { … }` subquery only reads is now classified `r`
  instead of `rw` — `EXPLAIN`, Bolt, HTTP and every client report the body's
  access: a write in any branch (a `UNION` arm, a `NEXT` stage, a nested
  `CALL { … }`) still makes the statement a write, and `CALL { … } IN
  TRANSACTIONS` stays one. Surfaces that admit only reads, such as managed
  reads and the MCP read tool, now accept read-only subquery statements
  (ADR-0820).
- A write statement inside an explicit transaction on a read-only
  database (Python `read_only=True`, `relate serve --read-only` over HTTP
  or Bolt) is now refused at the statement with
  `WriteOnReadOnlyAccessDatabase`, as in auto-commit, instead of being
  accepted, visible to later statements, and refused only at `COMMIT`.
- A script whose first character is a UTF-8 byte-order mark now runs
  instead of failing with a syntax error — Windows PowerShell prepends
  one when piping a script, and Windows editors write `.cypher` files
  with one. A single leading U+FEFF is stripped from script input
  (`relate query` one-shot and piped stdin, `pull`/`push` `--query`,
  the script runners); a U+FEFF anywhere else is still a syntax error.

### Security

- A markdown vault file that adds a label through its `labels:`
  frontmatter now carries that label's key property mirroring its
  filename: a mismatched or missing key refuses the open naming the
  file, a `(label, key)` pair held by two files refuses naming both,
  and a wikilink onto a claimed identity refuses instead of stubbing a
  second node. The checkpoint refuses the same shapes over the graph
  (ADR-0806). A key-choice refusal — a key value that disagrees with
  its filename, or a property of the wrong shape — now names the fix
  on the load too: the same committed-ontology remedy suffix
  (`pin another property by declaring key: true …`) the checkpoint
  refusal carries. A `labels:` claim on a label only a wikilink stub
  carries (no directory of its own) enforces at the open too —
  against the key the stub itself materializes — so a vault that
  would open and strand its first checkpoint now refuses the open
  there.
### Notes

- ADR vault status reconciliation: 86 supersession targets flipped to
  superseded with status notes, 26 governing proposals accepted, 20
  ghost reference nodes repaired, 3 frontmatter parse failures fixed —
  vault queries by status now match the decision graph
- The adr-numbers CI check now enforces the accepted-before-merge
  gate: an implementation change may co-land or title-cite an ADR only
  when it is already accepted or superseded; prose-only changes keep
  landing proposed ADRs ahead of their implementation
- WGS-84 `point.distance` parity is pinned as a band, not bits: the
  engines' haversines are operation-for-operation identical (same
  conversion order, same grouping, same `2·atan2(√α, √(1−α))` ending,
  same 6,378,140 m radius — verified by a bit-level trace against live
  Neo4j 2026.09), and the last digits of near-antipodal answers follow
  the trig library, not the formula (the reference JVM's `Math.sin` is
  1 ULP below the correctly-rounded value at near-π/2 arguments; every
  libm Relate targets returns the correctly-rounded one). The
  well-conditioned pair is bit-exact against the reference and asserted
  so; the near-antipodal band is asserted to tolerance.
- New `pr-classify` CI lane labels every pull request (drafts included)
  `complexity:*`, `risk:*`, and `changelog:*` from one Fireworks Rune
  decision-model pass over its description, ADRs, and diff; policy lives
  in `scripts/pr_classify.py` and AGENTS.md sends a merging agent to the
  `changelog:` label before the flip
- Dependency bump: ontology-graph-spec 0.14.0 → 0.14.1 (upstream: validator
  dedup, float-parsing spec-test cases; no new released spec version). The
  regenerated third-party notices also pick up the fancy-regex 0.20.2 MIT
  entry #1199 added to the shipped closure without regenerating them.
- The stored-value decode seam (the WAL's tagged-JSON value form, the
  Query API typed-value codec) keeps replaying every year a write seam
  accepted: the width cap is the Cypher literal's gate, not the stored
  model's bound, so a store written by an older engine carrying a
  wider year still opens — the decode entry's documented contract, now
  stated for years the way it long was for zone ids.
- The dispatch-once walks also serve the durable decode's invariant check and
  the `Value::vector` constructor's, both of which ran per coordinate on the
  open path.
- `relate import` spends less per row: property names are borrowed instead of
  cloned, the per-label and per-type counters allocate once per distinct
  name, and the id map, group table and key interner use a fast
  non-cryptographic hash. On a 5.4M-node, 9.4M-relationship Parquet import
  the parse-and-coerce pass drops about 30% and the whole import about 8%,
  with the same store bytes and the same peak memory.
- The `coll-zip` preview row reopened per ADR-0756 (one row edit, no gate
  rewrite): `RELATE_PREVIEW=coll-zip` (and the `--preview` flag, the
  store's `relate.yaml` `preview:` list, and the typed open option) resolves
  again, enabling `coll.zip` — callable and `SHOW FUNCTIONS`-listed only
  under the opt-in, the ordinary unknown-function rejection while off
  (ADR-0497).
- `relate import` builds each node and relationship property map once from the decoded spill record (`PropertyMap::from_entries`) instead of inserting property by property; the checkpoint phase of a 5.4M-node import is about 9% faster with identical output.
- Dependency batch: sha2 0.11 (digests render hex explicitly), rustyline 19,
  saphyr and saphyr-parser 0.4, regex 1.13.2, and the
  configure-aws-credentials and android-emulator-runner bumps.
  build-helper-maven-plugin stays at 3.6.2 until the polyglot lane's
  Maven image reaches 3.9.0.
- Added the `nested-bodies` corpus lane to `relate-query-latency` (five call
  shapes over the LDBC SF0.1 store: inline expression, expression-bodied
  local function, `CALL` subquery, query-bodied local function, local
  procedure) and a hermetic ratio guard, `nested_body_shapes`, that keeps the
  shapes within bands of each other. Test infrastructure only.

## [1.5.0] — 2026-12-01

### Added

- The agent-feedback pointer is now hard to miss (ADR-0588 revision): an
  agent-mode run's first failing diagnostic carries a hint prefilled with
  the failing command and its error code, worded by the grant — a live grant
  gets the report-first, approval-gated instruction with a ready
  `relate agent-feedback` command; no grant points at `relate feedback
  enable`; an opted-out telemetry ladder shows nothing. `relate
  agent-context` prints a `Feedback:` block, agent-mode `relate --help`
  ends with one pointer line, and the skill bundle leads with an imperative
  "report friction before moving on" section (draft the friction, show the
  person, send only after their approval).
- `relate extension install <name> --from URL` installs a package from a URL: the
  manifest the URL names (a last path segment ending in `.json`), or a path
  `extension.json` is appended to, with the executable fetched from the manifest's own
  folder or a relative subfolder. A pasted `github.com` blob or tree URL is rewritten to
  its raw-content form first, so the page you browsed installs as-is.
- `LOAD CSV` reads `http://` and `https://` URLs when `relate query` is given
  `--load-csv-remote`. Redirects are followed (up to 10 hops), an `https` URL never
  downgrades to `http`, and the 8 MiB source limit binds the decoded body. The flag is
  off by default, is not accepted by `relate serve`, and adds a `load-csv-remote` cargo
  feature (in the `full` and `agent` bundles). Embedding applications opt in with
  `OpenOptions::load_csv_remote`, supplying their own fetcher; the engine takes no
  networking dependency (ADR-0723).
- `relate import` builds a new store from neo4j-admin-style CSV or Parquet
  files (local paths, globs, or http(s) URLs) in one streaming pass: delimiter
  and column types are detected, ids resolve across files, and the store opens
  with a clean WAL and a range index per named id property. An existing target
  exits 5, rejected input exits 6 with the file and line (ADR-0724).
- Parquet inputs keep their own column types; plain column names are mapped
  with a two-row name-mapping file or an inline
  `--nodes 'Tag={tagId:ID(Tag)=Id; name=TagName},tags.parquet'` mapping.
- Parquet dates and timestamps import as `date`, `localdatetime` and `datetime`
  values (or ISO-8601 text through a `:string` header type); spaces around the
  commas of a file list are ignored.
- Remote inputs include presigned S3 URLs (query string kept as given);
  native `s3://` is not read.
- `linenumber()` and `file()` now work inside `LOAD CSV`: `linenumber()` is
  the 1-based record number (the header is line 1 under `WITH HEADERS`),
  `file()` is the source as the query spelled it, and both are `null`
  outside a `LOAD CSV`. They were listed but failed as unknown functions.
- A relationship type list written with the deprecated `|:` separator
  (`MATCH (n)-[:R|:T]->()`) now raises a `01N01` deprecation notification
  (`':R|:T' is deprecated. It is replaced by ':R|T'.`), under `EXPLAIN` and
  `PROFILE` (a plain run carries no statement-scoped notification).
- `relate import` reads vector columns: a quoted
  `"emb:vector{coordinateType:float,dimensions:768}"` header (neo4j-admin's
  spelling; `byte`, `short`, `int`, `long`, `float` or `double`, 1 to 4096
  dimensions) makes a CSV column of `;`-separated coordinates, or a Parquet
  list or fixed-size-list column of numbers, a `VECTOR` value. A wrong length,
  a non-number or an out-of-range integer is a rejected row. No vector index is
  created; run `CREATE VECTOR INDEX` afterwards.
- `PROFILE` of a vector `SEARCH` (and `db.index.vector.queryNodes`) now reports which path answered it: `VectorScanMatrix` and `VectorScanValue` count the scans the packed matrix and the `Value` scan each served, on the operator that ran them (`ClauseMetrics::vector_scan` in Rust).
- A store may carry `relate.yaml` at its root — a markdown vault, a native
  directory, or in-band inside a `.rl` bundle — declaring the preview features
  its clients admit (`preview: [ontology]`). Every open of the store resolves
  them with no environment variable or flag, as an additive union with
  `RELATE_PREVIEW` and the new typed opt-in; an unknown key, feature name, or
  format version refuses the open naming the file. An empty or comment-only
  file declares nothing. `relate clone` carries the file into the clone, and
  into a markdown vault also the committed ontology file (`ontology.yaml`, or
  the file `markdown.ontology` names) at the same path (ADR-0719).
- To set or change a `.rl` bundle's config, put a `relate.yaml` next to the
  `.rl` file: the next writable open validates it, stores it in the bundle,
  and renames it `relate.loaded.yaml`. An empty `relate.yaml` clears the
  bundle's config; a read-only open leaves the file for the next writable one.
- The typed preview opt-in: `--preview NAME[,NAME]` on `relate query` and
  `relate serve`, `preview=` on the Python `connect`/`Connection`/`Database`,
  and a `preview` parameter on the wasm `RelateDb` constructor and `open` —
  the only preview source a wasm page has. A repeated `--preview` adds to the
  set.
- `SHOW SETTINGS` lists one `relate.preview.<name>` row per enabled feature,
  its description naming which sources enabled it, and runs from any namespace.
- `markdown.ontology` in `relate.yaml` relocates a vault's committed ontology
  file; a JSON Schema for the file ships at
  `relate/relate-storage/schema/relate-yaml-1.schema.json` for editor
  validation.
- Under `RELATE_PREVIEW=ontology`, `CALL dbms.listCapabilities()` lists an
  `ontology.supported.version` row: the highest Ontology Graph Spec
  version the engine accepts, today `1.1.0`, mirroring Neo4j's own
  capability entry so ontology tooling reads the same fact from either
  engine. Stores opened without the opt-in answer the same four rows as
  before.
- Embedded Rust API: `Connection::set_access_mode(AccessMode)` arms the same engine-side refusal for any caller (default `Write` refuses nothing).

### Changed

- `EXPLAIN` and `PROFILE` plan nodes show the planner's own estimate, with a
  new `EstimateProvenance` (`measured`, `sampled`, `statistic` or `defaulted`) naming the
  ladder level behind `EstimatedRows`, in the plan wire, the `relate.plan/v1`
  document and the Go, Java, JavaScript and Python clients. A `defaulted`
  estimate is the default-selectivity table's guess, not a measurement. A bare
  relationship start (`MATCH ()-[:T]->()`) no longer shows the type's row
  count, and a filtered scan no index serves shows its default-selectivity
  estimate instead of the whole label count (ADR-0708, proposed).
- Vector values now store their coordinates packed per family (4/8/8 bytes
  per coordinate instead of 48): a 10k × 384 vector store uses ~45% less
  process memory, vector `SEARCH` answers ~2× faster than the previous
  packed-matrix release on the same workload, and bulk loads are ~3×
  faster. Answers, scores, orderings and the durable JSON are unchanged.
- The Go client's `relate.Vector` is replaced by `relate.IntVector`
  (`DType`, `Ints`) and `relate.FloatVector` (`DType`, `Floats`): the
  coordinate family is the type, so a vector binds through the matching
  putter and a nil coordinate slice binds a zero-dimension vector.
- `relate push --query` now fails with a shape error when a returned variable
  holds a scalar at run time, such as `UNWIND [1, 2] AS n RETURN n` or
  `WITH 1 AS n RETURN n` (both pass the static graph-shape check). The scalar
  was previously dropped silently; a `null` cell (an absent `OPTIONAL MATCH`
  element) is still skipped.
- An `http(s)` `LOAD CSV` source now fails with `LOAD CSV remote sources are not enabled`
  instead of the generic `LOAD CSV file unavailable`, and an enabled fetch reports one
  generic reason (`HTTP <status>`, timed out, redirect refused, unreachable, invalid URL,
  credentials in the URL) that never names the URL. Local-file messages are unchanged.
- `SHOW DATABASES` reports the served endpoint in its `address` column — the
  bound `host:port` of the Bolt (else HTTP) listener — instead of the fixed
  `localhost:7687`, and null on an embedded store that no surface serves.
- `relate agent-feedback` is gated by the person's feedback grant alone: `DO_NOT_TRACK`,
  `RELATE_TELEMETRY` and the config `telemetry` key govern automatic usage metrics only
  and no longer suppress a granted report, the agent error hint, or the `relate feedback`
  state line. The install/upgrade grant ask stays quiet when telemetry is off.
- Every `agent-feedback` outcome carries a plain-language `message` (also printed to
  stderr) saying whether the report went out and what to do next, and only `sent` exits 0:
  a `skipped` outcome now exits 1. The `do_not_track` and `telemetry_off` reasons are gone.
- A FLOAT32 vector now counts 4 bytes per coordinate against a statement's workspace budget (it counted 8), and the vector `SEARCH` scan reads one property per candidate instead of rebuilding every candidate's full property map.
- Native store directories now carry `.relate.lock` / `.relate.writer`
  ownership markers with `RELATE-LOCK-v1 root|wal` role bytes instead of
  the pre-rename `.cypherlite.*` spelling; a store still carrying the
  legacy spelling is adopted in place at its first writable open, and a
  read-only open of an un-adopted store refuses naming that repair
  (ADR-0738).
- A markdown vault's committed `ontology.yaml` no longer installs the ontology
  document (`db.ontology.get`, `Database::ontology_document`) unless the
  `ontology` preview feature is enabled by some source — declare it in the
  vault's `relate.yaml` to keep the previous behavior. The file's key
  bindings, relationship vocabulary, graph type and indexes still apply on
  every open.
- The copyright holder in the license notices now reads `Copyright 2026 Neo4j, Inc.` (was "The Relate Authors") — the LICENSE appendix and the copies shipped with the Python wheel, the .NET client and the binary releases, plus the third-party notices, matching the website.

### Fixed

- `round()`'s precision argument accepts the full int32 range instead of
  erroring above 15: a precision at or above the value's own decimal scale
  returns the value unchanged (live-verified against the reference engine),
  a precision above the int32 range fails naming the bounds, and a negative
  one keeps its ArgumentError with the reference engine's message.
- The `duration.between`/`duration_between`/`duration.in*` family's rejection of
  non-temporal operands now reports live Neo4j's message byte-for-byte —
  `Invalid call signature for Between: Provided input was [String("abc"), String("def")]`,
  the echoed inputs rendered as Neo4j's `AnyValue.prettyPrint()` prints them
  (`Long(123)`, `Double(1.500000e+00)`, `Boolean('true')`, `List{…}`, `Map{k -> v, …}`,
  bare-id entities, `ByteArray[…]`, `UUID(…)`, temporals/points in display form) —
  instead of the engine's own `Invalid call signature: <spelling> needs temporal values`
  wording. Class (`ProcedureError`), GQLSTATUS (42001) and the
  `Neo.ClientError.Procedure.ProcedureCallFailed` Bolt code are unchanged. Every
  rendering shape and both rounding-carry signs were probed against
  Neo4j 2026.10.1 (REL8-2359).
- A deprecated function called inside a SEARCH match filter (`id(m) IN …`) now reports one deprecation notification per call site, like every other call position, instead of one for the whole statement.
- A scalar right operand of `IN` — e.g. a number, string, boolean or temporal parameter — now answers as membership in the one-element list holding it (`x IN 7` is `x IN [7]`), instead of raising a type error. Containers that are not lists (a map, a vector) still raise the type error, the compile-time literal form (`1 IN 2`) still rejects, and vector/fulltext search filters keep their own list rule.
- A unit `CALL` subquery whose body ends in another `CALL` subquery no
  longer changes the outer row count: the outer rows pass through
  unchanged (an empty inner stream used to drop them, a many-row one
  duplicated them), matching Neo4j; `WHEN` branch bodies ending in a
  nested unit `CALL` keep the driving row the same way, and the
  trailing `FINISH` workaround is no longer needed (#921)
- A property predicate inside a fulltext `SEARCH` window's inner `WHERE` (e.g. `WHERE p.age > 20` in `SEARCH p IN (FULLTEXT INDEX ix FOR 'red' …)`) now rejects with Neo4j's invalid-predicate error instead of silently filtering; the same filtering remains available through the MATCH's own `WHERE`. Vector windows keep their predicate forms unchanged.
- A builtin call whose declared return type is a list, used where a boolean is required (e.g. `WHERE tail([1,2,3])`, `x AND labels(n)`), now raises a compile-time coercion type error instead of taking the deprecated list-to-boolean conversion. Parameters, property reads and projections keep their answers.
- A `--github` install records its pin before the package lands and rolls it back when
  the landing fails, so a failed install can no longer leave an installed package whose
  recorded pin is missing (which would have let a later install approve a moved pin
  silently).
- Component accessors (`.year`, `.month`, `.day`, `.week`, `.weekYear`, `.ordinalDay`, `.dayOfWeek`, the clock parts, `.offset`, `.timezone`, …) now read far-year values (±999999999) instead of failing with "no such component". `.epochSeconds`/`.epochMillis` on a far-year datetime read exactly while the millisecond count fits a 64-bit integer, and otherwise fail with a typed out-of-range error, as the reference engine does.
- `USING INDEX n:L(p)` is accepted when the `WHERE` clause reads that property with `IS NOT NULL` (a range index serves it), instead of failing as an unfulfillable hint. `IS NULL` still cannot fulfil a hint.
- Arrow vector columns record their coordinate kind in the field's value-type
  marker (`relate.value_type=vector-v1:FLOAT16`, `vector-v1:BFLOAT16`, and the
  other six kinds), and the decoder checks the physical Arrow dtype against it,
  so a FLOAT16 or BFLOAT16 vector no longer round-trips as FLOAT32. The older
  unkinded `vector-v1` marker still decodes, inferring the kind from the dtype;
  readers older than this change reject the new marker.
  The Arrow writer now also refuses a FLOAT16, BFLOAT16 or FLOAT32 coordinate
  its kind cannot hold exactly (an integer such as 100000 under FLOAT16)
  instead of writing a batch the reader rejects.
- `relate.Point` is now hashable (consistent with `==`, `-0.0` and `0.0`
  hash alike), so a point works as a dict key or set member, and
  `Relationship` supports `in` over its properties like `Node` does.
- A standalone call to a local procedure (`DEFINE PROCEDURE`, behind
  `RELATE_PREVIEW=local-callables`) returns the procedure's columns: `CALL p(1)`
  and `CALL p(1) YIELD *` no longer return an empty result, and `CALL p` takes
  its arguments from same-named query parameters. Local calls also follow the
  call-site rules of registered procedures: `YIELD *` is for a standalone call
  only, a query cannot end with `CALL … YIELD`, an in-query call needs
  parentheses, and an aggregate cannot be a call argument.
  A literal argument that contradicts the declared parameter type is a
  compile-time `Type mismatch` error, as a contradicting literal default already
  is; `NULL` fits any type and an integer literal widens to `FLOAT`.
- A graph expansion into a labelled node with inline equality filters
  (`MATCH (e)<-[:MENTIONS]-(r:Memory) WHERE r.current = true AND
  r.user_id = 'u0'`) no longer rebuilds the whole equality bucket for every
  input row; the per-row cost is bounded by the frontier, up to 37× faster
  on a 10,000-row bucket.
- A `USING INDEX` hint is now accepted over a `point.withinBBox(…)` predicate on
  the hinted property and on a relationship variable whose pattern carries the
  hinted type (`MATCH ()-[r:REL]->() USING INDEX r:REL(age) WHERE r.age > 1`);
  both were rejected as unfulfillable (42N76).
- A `MATCH` with one pattern disconnected from an otherwise connected group
  (`MATCH (a)-->(b), (b)-->(c), (x)-->(y)`) now raises the `03N90` cartesian
  product notification; before, any two patterns sharing a variable silenced it.
- An `ANY`/`SINGLE` predicate over `nodes(p)`/`relationships(p)` of a
  `shortestPath` pattern now raises the `03N92` exhaustive-search notification.
- A `COLLECT { … }` subquery used as a predicate (`WHERE`, `FILTER`, a
  boolean operand) is now the compile-time list-to-boolean type error a
  list-returning builtin already was, instead of coercing silently.
- On the `system` database, a procedure call composed with `SHOW INDEXES`
  or `SHOW CONSTRAINTS`, and `SHOW CURRENT GRAPH TYPE` composed with any
  other command or `CALL` (whether `USE system` or the session routes the
  statement), are now rejected instead of running.
- `YIELD … WHERE` on a local procedure call (`DEFINE PROCEDURE`, behind
  `RELATE_PREVIEW=local-callables`) filters the yielded rows instead of failing
  with "not supported yet". The `WHERE` sees the yielded columns and the outer
  row; `OPTIONAL CALL` keeps the outer row when the filter removes every yielded
  row.
- Procedure calls are judged by their call site exactly as Neo4j judges them. Only
  the whole statement — one clause besides a leading `USE`, with no `UNION` arm and no
  `NEXT` part — is the standalone call. A `NEXT` part or `UNION` arm can no longer
  conclude with `CALL … YIELD`, and a call without parentheses or with `YIELD *` now
  fails everywhere but the standalone call, including inside `CALL { … }`,
  `EXISTS`/`COUNT`/`COLLECT` bodies and `WHEN`/`ELSE` arms. A lone non-void call without
  `YIELD` in a `NEXT` part or `UNION` arm fails with the missing-`YIELD` error.
  `USE <graph> CALL proc() YIELD …` now runs as the standalone call instead of failing.
  Local procedures (`DEFINE PROCEDURE`, behind `RELATE_PREVIEW=local-callables`) get the
  same verdict as registered ones at every position.
- A `CALL { … }` body or `WHEN`/`ELSE` arm without `RETURN` that ends in a procedure
  call now passes each outer row through once, as Neo4j does: a concluding
  `CALL proc() YIELD …` no longer multiplies the outer row by the call's rows, a
  concluding void call (`CALL db.awaitIndexes()`) no longer drops it, and a top-level
  `WHEN` arm ending in a call returns no rows. A `NEXT` stage ending in a void call now
  feeds the next stage one row, like a write stage. A standalone
  `CALL proc() YIELD …` statement is unchanged.
- Python threads no longer stall while a store opens or closes: the
  binding releases the GIL around the open behind `relate.connect()` and
  `reset()`, the checkpoint behind `flush()` and `close()`, and the
  in-memory-graph teardown at `close()` — previously every other Python
  thread in the process stopped for the whole of those calls (~0.4 s each
  on a tens-of-thousands-of-nodes store).
- `MERGE` now applies every repeated `ON CREATE SET` / `ON MATCH SET`
  clause in written order; before, only the last clause of a repeated
  kind applied and the earlier clauses' assignments were silently
  dropped (`MERGE (n:N {k: 1}) ON CREATE SET n.a = 1 ON CREATE SET
  n.b = 2` left `a` unset)
- The Bolt server ignored the READ access mode: a write committed inside `session.execute_read(...)` and inside a session opened with `default_access_mode=READ`. A write, read-write or schema statement under `mode: "r"` (the `BEGIN` or auto-commit `RUN` extra) is now refused with `Neo.ClientError.Statement.AccessMode` before anything is written, as in Neo4j; `"w"` stays the default and reads are unchanged.
- `relate push` of nodes carrying `datetime()`/UTC-zone datetimes, VECTOR
  properties (every coordinate kind — previously all failed except
  `FLOAT32`), or ±∞ FLOAT properties now succeeds against Neo4j/Aura
  instead of failing with HTTP 400: the encoder emits the server's own
  spellings (`OffsetDateTime …Z` for UTC-zone datetimes, the
  `INT8`/`INT64`/`FLOAT64` `coordinatesType` vocabulary,
  `Infinity`/`-Infinity`). A VECTOR property with `FLOAT16`/`BFLOAT16`
  coordinates or a non-finite coordinate now fails before any request
  with a named reason instead of a remote 400.

### Notes

- Planner (REL8-2249, stacked on the per-key statistics change, ADR-0696):
  an unindexed equality of a key whose statistics are built now prices its
  endpoint from them (the heavy-value count or rows over distinct values),
  and a function-wrapped equality such as `tolower(p.gender) = ...` from the
  raw distinct count, as a new `Estimate::Statistic` that carries the
  provenance; the default table (ADR-0694) answers only where the statistics
  return nothing. No query answers change.
  A cached plan that now reads the statistics replans once when they are
  first built (ADR-0700), then hits again.
- Planner (REL8-2248, REL8-2241): when two orientations of a pattern price
  the same on cost and seed rows, the seed whose estimate is the more
  trustworthy now starts the walk (a key statistic over the default
  table), instead of always keeping the written direction. A basis never
  overrides a strictly cheaper price. The scan-floored estimate kinds fold
  into one `Estimate::Scanned { rows, scan, basis }`, and `Basis` is now a
  public ordered type.
- Release tooling fix: a release cut's PyPI publish failed by
  construction — `release.yml` chained `publish-registries.yml`, and
  PyPI's Trusted Publishing does not support reusable workflows, so no
  registration could accept the chained token (the v1.0.0, v1.3.0 and
  v1.4.0 cuts each failed the leg and recovered by manual dispatch).
  PyPI now publishes through the inline `publish-pypi` job in
  `release.yml` (ADR-0710): a cut with `registries=true` lands
  `relate-db` on PyPI green from its own run. `publish-registries.yml`
  keeps its PyPI leg as the direct-dispatch recovery arm.
- Planner (REL8-2352): a range predicate with a literal bound on an
  unindexed key whose statistics are built now prices from the key's numeric
  minimum and maximum (values assumed uniform between them) instead of the
  default third; a parameter bound still prices from the default table. A
  cached plan that reads the statistics replans once when they are first
  built (ADR-0700). No query answers change.
- CI: `relate-import` joins the storage test shard — the crate had
  silently lost all PR test coverage when it landed; the shard-coverage
  guard fails every open PR, and main's push pipeline never runs the
  bats lane, so main carried the gap invisibly.
- Consolidation (ADR-0740): the nested-body projects-rows descent — the
  IR's `Query::projects_columns` and the executor's row-production
  ladder, previously two lockstep recursions kept in coordinated twin
  docs — is now one shared body-descent skeleton in the IR into which
  each layer injects only its concluding-clause verdict (the naming
  layer's `RETURN`-only base; the executor's planner-table base with its
  any-branch breadth and batched-call ruling). The executor's second
  recursion is deleted, the twins' divergent fabricated defaults over
  degenerate shapes become surfaced structural invariants, the naming
  verdict's match is exhaustive so a new IR clause variant is a compile
  error in both verdicts' homes, and a regression test pins the two
  verdicts' agreement over the nested-body vocabulary. Internal only —
  no dialect, output, or API change.

## [1.4.0] — 2026-11-27

### Added

- `EXPLAIN` and `PROFILE` of a `CALL { … } IN TRANSACTIONS` statement render
  the body's operators as plan children of the `CallSubquery` operator, so
  the plan shows what each batch runs without re-reading the statement; a
  plain `CALL { … }` keeps the opaque node. `PROFILE` also reports the batch
  facts on the operator — batches run, committed, rolled back under the
  `ON ERROR` policy, and the per-batch peaks (input and output row bytes,
  scratch, WAL payload) — in the plan table's `Details` marks
  `[in-tx batches=…]` / `[in-tx-peak …]` and the wire's `InTx*` metric args
  (ADR-0681).
- Statements now run under a wall-clock budget, the statement timeout
  (ADR-0692). The network surfaces default to 30 seconds: a Bolt statement
  past it fails with `Neo.ClientError.Transaction.TransactionTimedOut`, an
  HTTP request answers 408, an MCP tool call returns the error text, and a
  streamed answer ends with the timeout as its in-band error. A request sets
  its own budget, longer or shorter — Bolt `tx_timeout` in `RUN`/`BEGIN`,
  HTTP `maxExecutionTime`, MCP `timeout_seconds` — and `relate serve` takes
  `--query-timeout-secs` (the default) and `--query-timeout-max-secs` (an
  operator ceiling over every request, `0` = none). The embedded library, the
  C ABI and the CLI apply no default: `Connection::set_statement_timeout`,
  `relate_conn_set_statement_timeout`, the CLI's `--timeout` and the new
  `.timeout [DURATION|off]` dot command, and a per-connection option in the
  Python (`Connection.statement_timeout`), JavaScript, Go, Java, Swift and .NET
  clients opt in. A timeout inside `CALL { … } IN TRANSACTIONS` rolls back the
  in-flight batch, keeps the committed ones, and is never absorbed by
  `ON ERROR CONTINUE`.
- Four Neo4j/APOC procedures that client tools call but Relate had no
  implementation for now work with no client change and no preview opt-in:
  `db.create.setNodeVectorProperty`, `db.create.setRelationshipVectorProperty`,
  `apoc.create.addLabels` and `apoc.merge.relationship` (ADR-0699). Each is
  re-implemented as a Cypher body the query front-end injects and rewrites
  away — `SHOW PROCEDURES` lists them as `WRITE` procedures with
  descriptions naming their Cypher form. `neo4j-graphrag`'s
  `SimpleKGPipeline` writer now runs unmodified against `relate serve`.
  `EXPLAIN`/`PROFILE` of such a call shows the rewritten subquery rather
  than a procedure node.
- Experimental opt-in for the Vortex columnar property store
  (ADR-0665/0703), default-off everywhere: the `vortex-store` build
  feature plus `RELATE_PREVIEW=vortex-store`,
  `OpenOptions::vortex_store`, and the `--vortex-store` CLI flag on query
  and serve. Attaching changes the storage representation (point reads,
  equality and aggregate lookups route to a columnar store; writes
  publish through its delta overlay) — answers, the Cypher dialect, and
  the checkpoint format are unchanged. Python, JavaScript and the other
  C-ABI clients opt in through the environment variable only this round.

### Changed

- The HTTP Query API streams an auto-commit statement's rows as the engine
  produces them (ADR-0682): an answer past the stream threshold is encoded
  batch by batch into the chunked body, so a multi-million-row result no
  longer has to fit the server's memory. An error after the chunked head is
  written in-band as an `errors` member after the rows, and a client that
  stops reading ends the statement at the socket write timeout
  (`HttpConfig::write_timeout`).
- Bolt serves an auto-commit result as a stream: `PULL {n}` is answered from
  bounded batches the statement produces on demand, so a driver paging a
  multi-million-row result no longer makes the server buffer it whole, and
  `DISCARD` finishes the statement without encoding the rest. A statement
  whose execution fails after rows were delivered now reports the FAILURE at
  the `PULL` that reached it. A client that stops pulling has its statement
  stopped after the library-level `ConnLimits::pull_idle_timeout` (default:
  the idle read timeout); the next `PULL` answers
  `Neo.ClientError.Transaction.TransactionTimedOut`. `--max-result-bytes`
  now bounds each streamed batch rather than the whole result, which is no
  longer held. Statements inside an explicit transaction still buffer.
- A shortest-path pattern between two label-only endpoints, such as
  `allShortestPaths((rack:Rack)-[:HOLDS|ROUTES|CONNECTS*]-(router:Router:Egress))`,
  now lists the end label's nodes and runs the shared multi-source sweep
  with the early stop (ADR-0690). On a 3,100-node, 10,200-relationship
  network graph (600 racks, 30 egress routers) the query returns the same
  58,113 paths in about 0.4 s of CPU instead of about 1.8 s.
- Per-label and per-type count subqueries such as
  `CALL (label) { MATCH (n:$(label)) RETURN count(n) }` now answer from the
  maintained counts instead of scanning the store once per label or type.
- A pattern comprehension `[(n)-[:R]->(m) WHERE … | f]` evaluates as the
  `collect { MATCH … WHERE … RETURN f }` subquery that is its meaning
  (ADR-0685, REL8-1372): one evaluation path with the nested body's
  planning and the workspace admission's memory bound, instead of a
  dedicated materializing walk. One reconciliation edge follows subquery
  rules by design: a var-length relationship slot rebinding an outer
  single-relationship binding is now the plan-time
  `GroupVariableReuse` error rather than a null reconciliation (the
  list-bound and single-hop spellings keep their answers). The path
  variable keeps its own semantics: `[p = … | …]` shadows an outer name
  of the same spelling for the comprehension's whole scope, exactly as
  before (a nested subquery's references included).
- Bolt's `--query-timeout-secs` now defaults to 30 seconds instead of off.
  Statements that legitimately run longer set `tx_timeout` per request, or
  start the server with `--query-timeout-secs 0`.
- A directed two-hop `MATCH (a)-[:R]->(b)-[:S]->(c) RETURN count(*)` (or
  `count(c)`) is now answered by one tally per distinct middle node instead of
  one visit per path: on a 100k-node, 2.4M-edge graph the 58M-path count drops
  from 7.0 s to 0.29 s with the same answer (ADR-0693). Opposite-direction,
  undirected and longer chains are unchanged.
- A grouped count over a fixed pattern whose keys are properties of one node
  and whose aggregates are plain counts (`MATCH (f)-[:R]->(p) RETURN
  p.name, count(f)`) now counts per key node and collapses nodes with equal
  key values at the end, instead of hashing a key per binding: a 2.4M-edge
  in-degree top-3 runs in about half the time with the same rows.
- `ON CREATE SET labels(n) = …` keeps the merge pattern's own labels on the node it created: the overwrite unions the pattern's names into the written set, so re-running the same `MERGE` matches instead of creating a second node (ADR-0695). Plain `SET labels(n) =`, the `ON MATCH` arm, and `+=` / `-=` are unchanged.
- Cached plans now survive commits that do not touch them: a statement's plan
  is re-planned only when a schema change or a graph replacement lands, when a
  label, relationship type or property key the plan reads drifts past twice its
  planned cardinality, or when a drifted plan's measured execution work degrades
  past twice its baseline. Previously every applied commit invalidated every
  cached plan.
- The `planCache` result metadata every surface reports (CLI, Bolt, HTTP, Rust)
  spells its re-plan outcome `replan` instead of `replan-generation-mismatch`,
  and the value now means one of four causes rather than any commit: a schema
  change or graph replacement, a commit that created an absent name the plan
  resolved, a degraded plan grade, or the per-key value statistics the plan
  read changing (ADR-0700).
- `ORDER BY … LIMIT` over a node scan is much faster on large graphs. A
  candidate the top-k window would reject now costs its sort keys only, with
  no projected row built, and an `ORDER BY id(n)` page over a labeled scan
  (with an optional property comparison in `WHERE`) stops scanning once the
  page is full. `MATCH (n:Label) RETURN n.k ORDER BY id(n) LIMIT 100` over
  100,000 nodes went from about 52 ms to about 1.5 ms. Answers are unchanged,
  and a projection or `WHERE` that can raise on a row past the page keeps its
  full scan and still raises.
- Vector `SEARCH` (and `db.index.vector.queryNodes`) now reads the indexed
  vectors from a packed `f32` matrix cached per index and refreshed
  incrementally on writes, instead of re-reading every candidate node's
  property map per query: a 10,000-node × 384-dimension index drops from
  19–61 ms to ~2–5 ms per search, independent of how many other properties
  the indexed nodes carry, and the speed holds across writes to those nodes
  (an access-counter `SET` costs one row refresh, not a rebuild). Scores and
  answers are bit-identical; every case the matrix declines — FLOAT64
  vectors, older pinned readers, views with uncommitted writes — takes the
  previous scan unchanged (ADR-0705).

### Fixed

- The Linux installer refuses a system the release binary cannot run:
  `install.sh` checks the running glibc (`getconf`, `ldd --version` as
  the fallback) against the documented 2.35 floor and dies before
  downloading anything — naming the floor, the distro floor (Debian 12+,
  Ubuntu 22.04+, Fedora 36+), and the build-from-source and Python-wheel
  alternatives — instead of installing a binary the dynamic loader
  refuses at exec. A musl Linux, or any version the preflight cannot
  determine, is refused the same way (REL8-1841).
- `LIMIT n` without `ORDER BY` over a variable-length or quantified
  pattern now returns `min(n, total)` rows: the frontier-NFA rung's capped
  emission reconstructed one witness path per reached (start, end) pair,
  and when the LIMIT exceeded the pair count it returned that pair-level
  list as the whole answer, dropping every further path. Counts and writes
  behind such a `LIMIT` were wrong (`RETURN p LIMIT 100` over four paths
  returned one row; `WITH a, z LIMIT 100 RETURN count(*)` answered 1). An
  unfilled cap now falls through to the walker's cap rider, and PROFILE
  names the reason `short-cap`.
- `count(*)`, grouped counts and `count(DISTINCT …)` over a pattern whose
  relationship variable is bound by an earlier clause (`WITH r`, `UNWIND`, a
  `CALL` body, a failed `OPTIONAL MATCH`) now honor the pin instead of counting
  every relationship of the pattern's type.
- `WITH … ORDER BY / SKIP / LIMIT … WHERE` filters the page the projection
  body produced, as Neo4j does, instead of taking the page from the filtered
  rows: `WITH x ORDER BY x LIMIT 5 WHERE x > 3` over 1..20 now answers
  `[4, 5]`, and a write fed by such a clause no longer receives a row the
  page cut.
- A POINT-index distance seek at or beyond a quarter circumference (~10,018 km)
  no longer drops points in the far hemisphere: the WGS-84 envelope took its
  latitude band from the angular radius clamped at a hemisphere, so a seek from
  0°,-10° silently omitted an 89°N point 11,021 km away, while the same
  statement answered correctly before `CREATE POINT INDEX` and with a spelling
  that defeats the index. Such radii now read the full posting set and the
  residual predicate filters it.
- `toString()` and `toStringOrNull()` now render list values in display
  form (`RETURN toString([1, 2])` → `'[1, 2]'`) instead of raising a
  compile-time `InvalidArgumentValue` — homogeneous list literals
  included, matching the Cypher 25 spec corpus. A byte array stays the
  one value `toString()` rejects; `EXPLAIN` and never-evaluated `CASE`
  arms containing such calls no longer fail the statement.
- `CALL { … } IN [CONCURRENT] TRANSACTIONS OF $batchSize ROWS` rejects a
  FLOAT batch size parameter (`NumberOutOfRange`) instead of silently
  truncating a whole FLOAT like `1.0` to its integer, and `IN $c
  CONCURRENT TRANSACTIONS` rejects a FLOAT concurrency with the integer
  TypeError instead of passing it as its truncated value — both matching
  live Neo4j (22N03)
- `CALL { … } IN TRANSACTIONS` in a `NEXT` part that follows a writing
  part is now rejected at compile time with
  `WriteBeforeCallInTransactions` (42I25) instead of running: the parts
  of a chained statement are one statement, so a writing part precedes
  a batched subquery exactly like a write clause does. A batched part
  followed by a reading or batched part keeps working.
- A result value that is small in memory but exponential once expanded
  (`reduce(acc = [1], x IN range(1, 60) | [acc, acc])`) is refused with the
  expression-memory-limit error instead of hanging the renderer, and a
  `table` or `markdown` cell longer than 4096 characters is cut with a
  trailing `…` (ADR-0691, REL8-641).
- An aggregating `WITH`'s trailing `WHERE` — the HAVING form, whose
  predicate carries an aggregate call — now filters the page the
  projection body produced instead of the groups before it, matching
  live Neo4j: `UNWIND [1,1,1,2,2,3] AS x WITH x AS g, count(*) AS c
  ORDER BY g DESC LIMIT 2 WHERE count(*) > 2 RETURN collect(g) AS gs`
  answers `[]` (was `[1]`), and a write fed by such a clause no longer
  receives rows the page had cut (REL8-2135).
- Go client: `Date`, `LocalTime`, `Time`, `LocalDateTime`, `DateTime`,
  `Duration`, `Point` and `Vector` parameters bind as their Cypher kinds
  through the typed C putters — previously they silently bound as property
  maps, so a value read from a result never round-tripped as a parameter.
  A `DateTime` with a `Zone` binds by that zone (the offset is re-resolved
  at that wall clock); entity values (`Node`, `Relationship`, `Path`)
  refuse as parameters — pass `.Properties` (or a path's elements)
  explicitly.
- `LOAD CSV … CALL (row) { … } IN TRANSACTIONS` now runs: `LOAD CSV` only
  reads a file, but the write-before-batched-subquery check counted it as a
  write and refused the bulk-load idiom with
  `WriteBeforeCallInTransactions`. A real write before the batched call is
  still refused.

### Notes

- Experimental Vortex columnar property store behind the new `PropStore`
  seam (REL8-1982): the engine's default property path is unchanged; the
  store is an open-time option (`vortex` snapshot format) whose
  implementation lives in the workspace-excluded experiment crate
  `testing/relate-vortex-lab`, keeping the crates.io publish closure
  vortex-free. A report-only CI lane publishes the measurement kernels,
  the LDBC SF0.1 and pokec-shaped numbers, and the engine before/after
  A/B; the dependency decision and its crates.io-release exit condition
  are recorded in the publish-closure ADR.
- Release tooling fix: the Chocolatey package's nuspec declares the
  license through `licenseUrl` (the SPDX URL) instead of the
  `<license>` element, which `choco pack` refuses (CHCU0002) — the
  v1.3.0 Chocolatey publish failed on it.
- Release tooling fix: the Chocolatey install script imports
  `Microsoft.PowerShell.Utility` explicitly — Chocolatey's PowerShell
  host does not auto-load it on every host version, and the installer's
  SHA256SUMS check died with "Get-FileHash is not recognized" on the
  v1.3.0 publish.
- Release tooling fix: the Chocolatey install script computes the
  binary's SHA-256 through the .NET crypto classes instead of
  `Get-FileHash` — Chocolatey's PowerShell host does not reliably load
  the Utility module (an explicit import did not survive it either),
  and the v1.3.0 install died at the SHA256SUMS gate on it.
- Release tooling fix: the release-notes prompt names the two output
  guard patterns the generation model kept quoting from changelog
  entries — connection-string schemes (`neo4j+s://host:port`) are
  refused as off-host URLs, and log lines embedding `host:port` as
  unaudited execution destinations, fenced or not; each rule carries
  the paraphrase the model should write instead.
- Release tooling fix: the release-notes prompt forbids `curl`, `wget`
  and `git clone` in unfenced prose — the output guard reads any line
  carrying a fetch verb as execution-shaped and refuses it without an
  audited destination; the mechanism is named in prose and the command
  rides in a fenced example.
- Release tooling fix: the release-notes prompt separates package-manager
  command words from registry domain spellings — the output guard audits
  every bare domain on a line carrying `npm`, `pip`, `cargo`, `brew` or
  kin, and the registries' own domains are not allowlisted, so prose
  pairing them refused as an unaudited destination; registries get their
  domain-free names instead.
- Test-infrastructure change: `relate/relate` and `surfaces/relate-cli` build
  their shareable test files as one `tests/integration/` binary per crate
  instead of one Cargo test target per file, so a one-line engine edit no
  longer relinks 195 + 58 engine-sized binaries. 149 relate files merge (46
  stay separate) and 55 relate-cli files merge (5 stay separate); the layout,
  the isolation rules and the generator are in
  `docs/testing/test-binaries.md` and `scripts/merge-test-binaries.py`, and
  `scripts/tests/test_merge_test_binaries.py` holds each committed `main.rs`
  equal to the generator's output (REL8-2187, from the #563 prototype).
- The wasm bundle's npm manifest and the files its build produces are
  now guarded: `cargo xtask check-boundaries` fails when a `js/` helper
  is missing from `package.json.template`'s `files` array, a `files`
  entry names no file the build produces, or an `exports` subpath points
  outside `files`; the build copies the whole `js/` directory so there is
  one inventory to keep in step.
- The Go client's standalone recipe (one link-time variable,
  `CGO_LDFLAGS="-L<dir>"`, with the module's own header and
  `-lrelate_ffi`) is documented in `clients/go/README.md` and
  `docs/api/go/spec.md`, and proven by `scripts/check-go-standalone.sh`
  in `make test-go`.
- Dependency batch: parquet and arrow-array 60.2.0, flate2 1.1.11, rstar 0.13.1,
  pyo3 0.30.1 (the Python bindings migrate to its renamed API), and the
  setup-dotnet, setup-uv, amazon-ecr-login, setup-go and
  maven-failsafe-plugin bumps.
- Planner (REL8-2217, ADR-0694 proposed): predicates no index serves
  (unindexed equality and ranges, function-wrapped equality such as
  `tolower(x) = tolower($p)`) now narrow their endpoint's estimate through one
  documented default-selectivity table, tagged as a default rather than a
  measurement, so a multi-pattern `MATCH` anchors on the selective side. No
  query answers change.
- Executor (REL8-2253, ADR-0701 proposed): the two-pattern comma hub join now
  engages only when its one enumeration of the second pattern is estimated no
  dearer than the nested loop's per-row expansions, so a selective first
  pattern no longer pays a full scan of the second (graph-benchmark Q6 comma
  form 147 -> ~22 ms). No query answers change.
- Release tooling change: the Java client now publishes to Maven Central
  with every ordinary release (`publish-maven-central` in `release.yml`
  gates on `!offline` alone, ADR-0704) instead of behind the manual
  `registries` opt-in. The npm/PyPI/crates.io legs keep the opt-in;
  `publish-registries.yml` with `maven=true` remains the recovery arm.
- Release tooling fix: a repo-signing-key rotation landed without
  re-signing the committed fixture, turning every PR's
  `review-scripts-test` lane red since. New
  `repo-signing-fixture-refresh.yml` re-signs the fixture from the
  `REPO_GPG_KEY` secret and opens a PR; the lane now also runs on the
  key and fixture paths so a rotation cannot slip past it again
  (RELEASING.md "Repository signing key" carries the rotation runbook).

## [1.3.0] — 2026-11-25

### Added

- The Windows release binary (`relate-windows-amd64.exe`) is signed with an
  Authenticode signature carrying an RFC 3161 timestamp at release time, so
  SmartScreen and enterprise download policies see a signed publisher
  instead of an unknown one (ADR-0594).
- The agent plan document (`relate.plan/v1`: the MCP `plan` and the FFI
  result plan) gains two always-present node fields, `fused_into` and
  `fused_metrics`, for the display-only steps an index-seek-started `MATCH`
  now breaks into in `EXPLAIN` and `PROFILE`. Both are `null` on a real
  operator; `fused_metrics` carries `{seek_ms, node_reads}` on a `PROFILE`
  seek step only.
- `SHOW CURRENT GRAPH TYPE AS CONSOLIDATED` and `AS FLATTENED` (CIP-275,
  ADR-0638), behind the new `RELATE_PREVIEW=graph-type-show-variants`
  opt-in. `AS CONSOLIDATED` shows independent property-existence and
  property-type constraints as the element types they would be; `AS
  FLATTENED` shows each node element type with its inherited labels,
  properties, defaults and undesignated constraints inlined. Both are
  display-only, work with `AS GRAPH`, `YIELD` and `WHERE`, and leave the
  stored graph type untouched; without the opt-in they fail with the
  authored preview error.
- Preview: `PATH [n, r, m]` builds a path value from an alternating
  node, relationship, node list (`RELATE_PREVIEW=path-construction`), and `||`
  over two paths that share a boundary node concatenates them into one path
  (`RELATE_PREVIEW=path-concatenation`). With a flag off, existing statements
  behave as before: the constructor fails with the authored preview error, and
  `||` on paths keeps its operand type error (ADR-0637).
- Preview: with `RELATE_PREVIEW=path-construction`, a one-element `PATH [n]`
  builds a zero-length path when the statement uses no variable named `path`
  elsewhere; with one, it stays a subscript of that variable. With the flag
  off nothing changes (ADR-0637).
- A markdown vault can carry its schema in version control: a committed
  `ontology.yaml` at the vault root declares key properties, the
  relationship vocabulary, the ontology document (`db.ontology.get`
  serves it; `set`/`drop` refuse while it is present — edit the file),
  the graph type, and the indexes (the spec's native
  `extensions.indexes` envelopes, validated and defaulted the way a
  `CREATE INDEX` would be). Every machine and fresh clone opens with
  the declared schema installed — fulltext and vector search live out
  of the box; a schema change is a PR (ADR-0649).
- Rust API: `Database::checkpoint_if_pending()` — the close-path
  checkpoint shape; explicit `checkpoint()` is unchanged.
- The .NET client is published to nuget.org as `Relate.Net`: every release builds
  one package carrying all five supported RIDs, and the release pipeline pushes it
  with a short-lived OIDC-issued key instead of a stored credential (ADR-0652).
  Install it with `dotnet add package Relate.Net`.
- The executor's per-statement memo budget is now an open-time setting:
  `OpenOptions::expression_memo_budget` or the
  `RELATE_EXPRESSION_MEMO_BUDGET` environment variable, in whole MiB
  (default 16, unchanged). `0` disables the budgeted memo tables for a
  no-memo control run; a negative or unparsable value fails the open
  naming the setting. Results never depend on the budget.
- `PROFILE` now reports what the expression memos did. A statement that used
  a memo gets a `Memo` column in the plan table (`hits/probes`, suffixed `*`
  when a memo gave up at its hit-rate review), and the plan carries the
  counters on the operator that ran them: `MemoProbes`, `MemoHits`,
  `MemoInserts`, `MemoRefused`, `MemoBytes` and `MemoDisabledCount` in the
  Bolt and HTTP plan args, and `actual.memo` in the `relate.plan/v1`
  document (C ABI, Python, MCP, CLI JSON; `ClauseMetrics::memo` in Rust,
  `PlanActual.memo` in Java). The datetime constructor memo's counters sit
  on the plan root beside a `kinds` list. The group is present only when a
  memo was probed, and `MemoBytes` is never part of `MemoryBytes`.
- The CLI installs and upgrades through six package managers: Homebrew
  (`brew install relatedb/tap/relate`), APT (`apt-get install relate`,
  amd64 and arm64 from the signed repository at relatedb.ai/apt), RPM
  (`dnf install relate` from the signed repository at relatedb.ai/rpm),
  winget, Chocolatey and Scoop — every channel's package built from the
  release's own signed, checksummed artifacts. On a package-managed
  install, `relate upgrade` names the package manager's own upgrade
  command and exits non-zero instead of replacing the binary, and the
  curl-pipe installers refuse to overwrite a package-managed install.
  The release gate now derives the Linux binary's glibc floor from its
  ELF symbol versions (refusing anything above the documented 2.35 cap)
  and pins the x86-64-baseline ISA note, so a .deb/.rpm install always
  starts on the declared-supported distributions.
- Every completed checkpoint reports its duration and its trigger on
  stderr.
- `OpenOptions::load_threads` and `RELATE_LOAD_THREADS` cap how many
  threads opening a store may use (default: the machine's available
  parallelism; zero or invalid values fail the open). A new
  `Database::open_peak_transient_bytes` reports the most temporary memory
  the open's snapshot decode and adjacency rebuild held at once, and a
  follower's gap reload refreshes it.
- `relate::params_from_map_with` is the per-entry parameter walk
  `params_from_map` now shares: the `parameter <name>:` error prefix, the
  value-depth check and the collect, with the value decoder supplied by the
  dialect (the HTTP typed fold passes its own).
- `CALL db.index.fulltext.awaitEventuallyConsistentIndexRefresh()` now
  executes as a void no-op instead of failing `ProcedureNotFound` — the
  engine applies committed index updates synchronously, so the wait is
  trivially complete, exactly like `db.awaitIndexes()`
  (ADR-0680; the 2026-11-24 corpus sync put the call in the full-text
  acceptance suite's setup)

### Changed

- `LOAD CSV` feeding an aggregation (or an ordered window) streams its
  records: the rows are handed to the consumer as they are read and never
  collected, so peak memory stops scaling with the file's record count and
  a part-sized file loads under the default per-allocation cap where the
  materializing form refused (ADR-0555, LABS-1845).
- The Java client's Maven Central deploy now rides the release's
  `registries` opt-in like npm, PyPI and crates.io, and a deployment
  publishes itself once Central validates it — no manual
  publish-registries dispatch afterwards, no Portal button. An
  unchecked dispatch (the default) publishes nothing anywhere, the
  Java client included, where the v1.2.0 cut attempted the jars from
  every release and failed importing an empty signing key. The release's
  chained call now forwards the four repository-level Central
  credentials a called workflow cannot see on its own, and the
  publishing plugin moves 0.7.0 → 0.12.0,
  whose deployment model reads the `warnings` field the Portal API
  newly returns — 0.7.0 crashed polling a validation the upload had
  already landed. A direct `publish-registries.yml` dispatch against
  the tag remains the recovery arm.
- `relate upgrade` no longer installs the agent skill into every detected
  agent when only some have it: the post-upgrade refresh updates only the
  agents whose bundle is installed and leaves the rest untouched (no
  prompt, no install, no hint, `--yes` included). The skill reaches new
  agents only when nothing is installed anywhere (the first-install
  prompt, or `--yes`) or through an explicit `relate skill install`
  (ADR-0632, REL8-1875).
- The Docker image's HTTP and Bolt startup log lines now match the Neo4j
  server's format — `Bolt enabled on 0.0.0.0:7687.` and `HTTP enabled on
  0.0.0.0:7474.` — so log-waiting tooling built for the Neo4j image
  (testcontainers and friends) treats the image as a drop-in replacement;
  the auth banner lines and the MCP startup notice are unchanged.
- A Ctrl-C during `serve`'s startup window is now handled cleanly — the
  shutdown watcher is armed before any port binds, so an early SIGINT
  shuts the server down with its final checkpoint instead of killing the
  process mid-startup.
- A `CALL` feeding an aggregation or an ordered window holds constant
  memory however wide its input-rows × procedure-rows cross product is:
  the composition streams into folding consumers (ADR-0555), where it
  previously materialized every composed row. A `CALL` whose consumer
  cannot fold now bills its composed rows against the expression memory
  cap instead of silently ballooning (ADR-0463).
- Three classification corners align with the facade's compile-time
  validator: a user-registered procedure that declares no yields is void
  at execution too; a NULL fulltext query on `db.index.fulltext.query*`
  answers no rows (the policy the SEARCH clause and the vector CALL
  already answer) instead of erroring; a YIELD of the non-declared entity
  spelling on a vector call reads Null instead of a phantom alias, and a
  per-row builtin's produced rows are no longer re-filtered through the
  stored-set argument predicate.
- A `LOAD CSV` seeding a per-row-independent tail (`MATCH … CREATE …`) runs
  its tail batch-major: the records are pulled in bounded batches and the
  remaining clauses run once per batch, so the driving rows never exceed one
  batch instead of the whole record stream. A bulk load of this shape now
  answers under the default per-allocation cap where it refused before (and
  peaked at 13.1 GiB for a ~490 MB store with the cap lifted); the tail's own
  containers stay charged as before, and the statement remains one
  transaction — an oversized commit is the explicit `CALL (a, b) { … } IN
  TRANSACTIONS` form the WAL-payload refusal names (ADR-0641, REL8-1845).
- Warm plan-cache hits no longer re-run the front end per statement: repeated statements with fresh literals see a 9× smaller planning window (point read 6.5 µs → 0.7 µs p50 in-process). A value-dependent compile verdict still surfaces as the compile's own error — a cached plan that fails with a type error re-runs the statement once uncached (REL8-1120, ADR-0651).
- The per-commit WAL record cap — a hard 64 MiB constant since ADR-0086 —
  is now 256 MiB by default and configurable at open:
  `OpenOptions::wal_payload_limit` for embedders, the
  `RELATE_WAL_PAYLOAD_LIMIT` environment variable (same `SIZE` grammar as
  every memory knob) for the CLI and served surfaces. A zero, negative,
  unparsable, or over-4-GiB value fails the open loudly naming the
  source; unset keeps the 256 MiB default; the refusal message names the
  configured value and keeps the smaller-transaction
  (`CALL { … } IN TRANSACTIONS`) remedy. One big commit in one statement
  no longer requires the rewrite — for example
  `RELATE_WAL_PAYLOAD_LIMIT=512mb relate --database ./mydata`
  (ADR-0650).
- Markdown vaults at scale open and close dramatically faster: a clean
  session (open + exit) no longer re-walks and re-renders every vault
  file at exit — a checkpoint with nothing to publish writes nothing
  (ADR-0646) — and both the directory walk and the file read run
  concurrently. On a 27k-file vault: unchanged session 4.1s → ~1.25s
  warm, cache-evicted open 7s → 1.8s, fresh-clone bootstrap ~1.65s; a
  100k-file vault now works at all (the sidecar's own 256 MiB bound,
  ADR-0648) and bootstraps in ~5.7s.
- `relate --read-only` opens skip the exit checkpoint by design; the
  first open of a fresh clone needs `--snapshot-format markdown` once
  (then plain opens work).
- A `CALL { … }` subquery feeding an aggregation (or a clause that may
  take the ordered window) streams its outer-rows × body-rows product
  instead of materializing it: the consumer pulls one merged row at a
  time, so peak memory is bounded by one outer row's body result rather
  than the input-row count times it (ADR-0555). The materializing form —
  and the `WHEN`/`ELSE` conditional's output buckets, which have no
  parkable consumer by grammar — now charge what they retain to the
  running total (ADR-0463), where the pre-conversion forms held their
  whole output unbilled (REL8-1845 items 3, 4 and the chargeable half
  of 5).
- **Memory:** the adjacency delta tier is a bounded transient buffer — delta hop vectors reserve at a 256-hop quantum above the power-of-two band (supernode-scale updates between checkpoints hold up to 37.5% less delta heap), and settled 4–7-hop chunks seal into the compact arena (spread workloads: -64% settled delta bytes). Write latency and read paths unchanged.
- Warm point-lookup statements (an index seek or label scan with a simple
  return or count/sum/avg fold, and their one-hop forms) run on the
  calling thread from their second execution: the per-connection
  query-worker handoff — the largest fixed cost left on a warm statement —
  no longer applies to them (ADR-0663).
- Every clause takes a bounded batch stream: `UNWIND`, `MATCH`, `CALL` and
  `LOAD CSV` no longer materialize their output for the consumer, so
  statements that previously refused against the workspace cap now run, and
  `PROFILE` reports a streamed `UNWIND` clause's own row count instead of 0
  (ADR-0660).
- Sustained writes and bulk imports no longer stall behind a WAL-rotation
  checkpoint. A checkpoint now freezes its cut — WAL pin, snapshot pin,
  schema and dirty-id image — and dumps beside in-flight commits instead
  of excluding them (ADR-0643); a commit group waits for a checkpoint
  only when the closed-segment backlog exceeds its bound (ADR-0644).
- A Bolt client writing a CREATE-only stream commits once per batch
  instead of once per statement, so write throughput is no longer
  bounded by per-statement commit cost (ADR-0642).
- A `tools/call` whose `arguments` is not an object is refused with the one
  wording `"arguments" must be an object` on both the product MCP server and
  the extension mount (including `report_output`), and `null` is now absent
  for every optional member: `{"parameters": {"rows": null}}` is no longer a
  shape error.
- `SHOW TRANSACTIONS YIELD *` now carries all forty live columns in alphabetical order, so `YIELD * RETURN elapsedTime` and `YIELD * WHERE ...` resolve every live name. Columns the embedded engine has no state for (timings, lock/page/heap counters, query id, planner/runtime, ...) are Null; `parameters`, `metaData` and `currentQueryStatus` are filled. A bare `SHOW TRANSACTIONS` still renders the seven defaults.
- A UUID operand beside a string no longer concatenates through `+`:
  `'a' + UUID()` and `UUID() + 'a'` now fail with a type mismatch, matching
  Neo4j, where they previously returned the UUID's text glued into a string.
  A UUID is still a property value, a list element and a `toString()`
  argument; `UUID() + []` and `[] + UUID()` still build a list.
- The per-statement nested-evaluation budget is 1 000 000 passes (was
  100 000, ADR-0670): million-row loads through nested `CALL` bodies no
  longer refuse at the 100 001st pass.
- The `SEARCH` clause's complex patterns and entity-constrained window join
  the default dialect (ADR-0678): a searching `MATCH` keeps every pattern
  shape the general `MATCH` machinery accepts — the
  `RELATE_PREVIEW=complex-search-patterns` opt-in and the pattern-shape
  rejections are retired with the reference implementation's own
  graduation — and `SKIP`/`LIMIT` page over the entities the whole MATCH
  statement keeps (its labels, property predicates, outer `WHERE` and
  pre-bound bindings restrict candidates before the window; the `LIMIT`
  counts survivors, not raw hits), for both index kinds and every pattern
  shape. The inner `WHERE` now serves full-text searches too, and its
  predicate family grows the entity match filter (`n IN <expr>`) and its
  id-spelled twin (`id(n) IN <expr>`), with a correlated `COLLECT`
  subquery allowed on the right-hand side. An index created inside the
  open transaction fails a search with the transient `IndexStillPopulating`
  rejection until the transaction ends.
- The `BINDINGS` spellings of the match modes parse and run (ADR-0679):
  `MATCH REPEATABLE ELEMENT BINDINGS` / `MATCH DIFFERENT RELATIONSHIP
  BINDINGS` (also after the plural forms) map onto their element twins'
  relationship-uniqueness semantics.
- a SEARCH over an eventually-consistent full-text index now fails with
  `EventuallyConsistentIndexNotSupported` instead of silently scanning;
  the `db.index.fulltext.query*` procedures remain the supported surface
  for such indexes (ADR-0680)
- the full-text corpus memo keeps one corpus per distinct index and
  analyzer (up to sixteen, least-recently-used) instead of a single live
  corpus, charging every retained corpus to the statement's memory meter
  and the query's shared live-bytes counter under the kernel memos' own
  ceiling, releasing on eviction and drop — a `COMBINE` alternating
  sources stops rebuilding each corpus per row, an `UNWIND` over index
  names into the procedures can never pin unbounded uncharged memory,
  and the retained corpus bytes are counted into the statement's joint
  memo budget and folded into PROFILE's memo group at the clause's end
  (ADR-0680)
- `UNWIND` of a list comprehension (`[x IN range(…) WHERE … | …]`) streams
  its elements: each element is bound, filtered and projected as the
  consumer pulls it, so the projected list is never built and an
  aggregating query's memory no longer scales with the list length
  (ADR-0555, REL8-1372). A pattern-comprehension source still materializes
  — the eval walk is not resumable; tracked on the same ticket.

### Fixed

- `string.regexReplace` now expands a `$n` reference to an existing
  capture group that did not participate in the match as an empty
  string, matching Neo4j: `string.regexReplace('abc', '(a)|(x)', '$2')`
  returns `"bc"` where it used to return `"nullbc"`. A group number past
  the pattern's group count is still rejected.
- Number literals glued to FLOAT32 suffix runs (`1.0F32`, `1.0f32`,
  `1.0e0F32`, `.4d32`) now fail as one `InvalidNumberLiteral` malformed
  literal (Neo4j's 42I07 shape) instead of a confusing "unexpected
  token" parse error, and a combining mark glued to any number is the
  same malformed run. The bare suffix spellings (`1.0f`, `.4d`, `1e4D`)
  and the `FLOAT32` vector type expression are unchanged.
- `duration({quarters: …})` now rejects the `quarters` map field with
  `Unknown field: quarters` (Neo4j's 22G0I) instead of summing it into
  the months lane — the integral, float and mixed years/months
  spellings all reject. The `d.quarters` accessor, the `q`/`Q`
  formatting-pattern letter and every other duration map field are
  unchanged.
- The vector index's `vector.quantization.type` config now accepts only
  `SCALAR`, `BINARY` and `NONE` (case-insensitive) and rejects every
  other spelling — `INT8` included — with an error listing the
  supported values. The legacy `vector.quantization.enabled` spelling
  now maps onto the type (`true` → SCALAR, `false` → NONE), and the
  default search-expansion factor follows the type: 1.0 for NONE, 1.5
  for SCALAR, 3.0 for BINARY. Indexes stored by older builds with the
  once-accepted `INT8` spelling keep working: the stored read maps it
  onto `SCALAR`, while `CREATE` rejects the spelling going forward.
- A list or string slice whose dynamically-evaluated FLOAT bound exceeds
  the int32 range now saturates the bound into that range instead of
  raising `NumberOutOfRange` — `[1,2,3][head([1.0/0.0, 'x'])..2]`
  returns `[]`, matching Neo4j (ADR-0631, superseding ADR-0175's
  dynamic-bound rule). Float-literal bounds still fail before execution,
  and `substring()` / `left()` / `right()` and list indexing keep the
  rejection.
- The `relate upgrade --yes` help line states what the flag does — install
  the skill when none is installed, without asking, while installed
  bundles update regardless — instead of the ambiguous
  "Auto-accept the post-upgrade skill refresh".
- Whitespace between the relationship dash and the arrowhead now parses —
  `MATCH (a) - [:R*2] - > (b)`, the spaced left head `< - [:R] - (b)` and
  the bracketless `-- >` all plan and run with identical plans to the
  glued forms, instead of failing with `expected node pattern after
  relationship`. A single bare dash with an arrowhead (`(a) - > (b)`,
  `(a)->(b)`) stays rejected as before, and comparisons like
  `RETURN (a) < -1` are unaffected.
- An unaliased map projection in `WITH` (`WITH m{.*}`) now plans and runs,
  with the output column named after the base variable — the same implicit
  name `RETURN` already gave it — instead of demanding `AS`
  (`NoExpressionAlias`). The variable is shadowed by the projected map, the
  aliased form is unchanged, and `WITH m{.*}, m` still rejects as a
  duplicate column name.
- `CALL p() YIELD *` on a procedure body with no terminal RETURN (a FINISH
  body) now reports its own rejection — "a procedure body with no terminal
  RETURN cannot be yielded with `*`" — instead of the shared
  must-name-every-item message.
- `NOT(b)` and `(b)` over a boolean or scalar alias in WHERE now validate
  and execute — the parens read as grouping, matching Neo4j — instead of
  failing with `UndefinedVariable` (the alias invisible to its own WITH's
  WHERE) or the single-node pattern rejection. The same spellings over
  node and path variables keep the single-node pattern-predicate rejection.
- A grouping-key variable read through a scalar function call beside an
  aggregation now validates and runs — `WITH count(n) AS c MATCH (m) RETURN
  toFloat(c) / count(m) AS coverage, c` executes with `c` as the group key
  instead of failing with `AmbiguousAggregationExpression`. Calls over
  non-grouped variables and aggregates hidden inside list literals keep
  rejecting.
- `ORDER BY` now reads the base variable of a bare projection item under
  `RETURN DISTINCT` — `RETURN DISTINCT m AS node ORDER BY m.p1 DESC` plans
  and runs (dedup on the projected value, ordering through the base
  variable) instead of failing with `UndefinedVariable`. Variables only
  derived from (`m{.p1} AS node`) or absent from the projection stay
  ORDER-BY-inaccessible under `DISTINCT`, matching Neo4j; and the
  unaliased spelling over a path/scalar/list-bound variable now rejects
  uniformly instead of passing by insert-order accident.
- `relate pull` (and `push`, the same `NEO4J_URI` resolution) now reaches
  a self-hosted server through a TLS Bolt `NEO4J_URI`: a
  `neo4j+s://host:7687` URI (also `neo4j+ssc`, `bolt+s`, `bolt+ssc`; the
  port may be omitted) resolves through ordered Query API origin
  candidates — `https://host:7473` then `https://host` (443), a
  plaintext Bolt URI `http://host:7474` then `http://host` (80) — the
  server's own port first, the generic web port as the proxied fallback,
  the first origin answering at the HTTP layer winning (ADR-0633). A
  failure that does not prove the request was undelivered (a timeout, a
  reset connection, a TLS or protocol error) is never retried on
  another origin, so a delivered request is never re-POSTed.
  Previously the TLS spellings built `https://host` (port 443 only,
  where a self-hosted server has no Query API) and a `+s` URI with an
  explicit non-default bolt port reused that port verbatim as the Query
  API port. Malformed ports (`neo4j://host:abc`, previously silently
  remapped to :7474) and scheme-less or unknown-scheme Aura-suffixed
  URIs now fail loudly with fixed text instead of being accepted
  silently; an `http://` URI to an Aura host is used as-is instead of
  being silently upgraded to `https`. Valid Aura and plain-Bolt URIs
  are unchanged.
- Wire envelope row objects now serialize with keys in the query's column
  order instead of alphabetically sorted (ADR-0634): every JSON surface —
  the WASM `execute` envelope, the C ABI envelope, the CLI
  `--mode json`/`jsonl`/`envelope` modes, MCP tool results — keys rows as
  the statement's `columns` array lists them, and every wire object
  follows its documented member order. `columns` remains the
  authoritative column order.
- A FULLTEXT index's configured `fulltext.analyzer` now analyzes its stored
  tokens and the query the procedures and a `SEARCH` without `WITH
  ANALYZER` run: an `english` index drops English stop words and
  Porter-stems both sides, so `refunds` finds `refund` and `charge` finds
  `charged` — previously the option was echoed but its stemming never ran.
  `WITH ANALYZER null` is no override (the query follows the index's
  analyzer) rather than a silent switch to the standard analyzer. Default
  (`standard-no-stop-words`) and `standard-folding` indexes are unchanged
  (ADR-0636).
- A registered call failing its own signature at runtime — `duration_between('abc','def')`,
  `duration(123, "s 'seconds'")`, `date(123)`, `date(duration('P1D'))`, the truncate
  spellings and a non-string timezone — now reports Neo4j's `ProcedureCallFailed`
  class (`ProcedureError`, GQLSTATUS 42001) instead of a TypeError or SyntaxError,
  matching Neo4j 2026.10.1 (ADR-0639).
- `PROFILE` runs the streaming path it reports: a `MATCH` feeding later
  clauses streams under `PROFILE` too instead of materializing its whole
  output, so the statement completes where the profiled form used to
  refuse with the per-allocation cap (a 1.66M-row cross product now
  profiles under the default limit), and every consumed clause reports
  its own rows, time and reads — the head clause's record states its own
  work, never the run's (REL8-1904).
- A predicate function's own variable now shadows a same-named outer
  variable in the compile-time kind checks: `ALL(p IN nodes(p) WHERE
  size(labels(p)) > 0)` over a path `p` no longer fails with
  `labels() requires a node, got PATH` — the bound element is the
  runtime's to check, and the unshadowed spellings keep their rejection.
- A subquery expression whose body pattern declares a name the enclosing
  projection dropped no longer fails to plan: `WITH DISTINCT p0 WHERE
  COUNT { MATCH (n0) … } >= 0` rejected the body's own `MATCH (n0)` as a
  read of the projected-away outer `n0`. The body's fresh pattern
  declarations are skipped; a name the projection still exposes stays a
  checked correlation, and direct reads of dropped names keep their
  rejection.
- A mixed aggregating projection whose non-aggregation part is arithmetic
  over a projected grouping key now plans and runs: `MATCH (n) WITH n.x + 1
  AS nx RETURN nx, nx - 1 + count(nx)` no longer fails with
  `AmbiguousAggregationExpression`. The front-end ambiguity check judges
  the variables such an expression reads, not the shape around them, and
  the planner's grouping-key leaf discipline decides the rest — a mixed
  part reading a variable no grouping key covers keeps its rejection.
- Under a configured logical graph size limit, concurrent writes no longer fail intermittently with `capacity exceeded`: a commit group now charges a dense id-array growth reservation once per group instead of once per group-mate crossing the same growth boundary. Single-writer admission is unchanged, and writes that genuinely exceed the headroom are still refused.
- A vault copied through a normalizing tool (macOS `tar`, zip, some
  sync tools) opens and heals to the canonical filename spelling:
  Unicode normalization no longer makes the vault unopenable
  (ADR-0647).
- Deleting, inside one explicit transaction, an entity an earlier
  statement of that transaction created no longer poisons the connection
  with `internal error` (`update counters are non-negative`): the delete
  statement now counts `nodes_deleted` / `relationships_deleted` (and
  `properties_removed`) instead of driving the statement's create counter
  negative. Same-statement create+delete pairs still net to zero, and a
  `CALL { … } IN TRANSACTIONS` batch deleting a node an earlier batch of
  the same statement committed reports both the create and the delete.
- `db.nameFromElementId` over a well-formed element id that names an unknown
  database now fails with the `EntityNotFound` class (GQLSTATUS `42001`),
  as Neo4j does, instead of a semantic error; a malformed id keeps its
  unexpected-format error.
- `datetime()` and `localdatetime()` reject a space-separated date-time text
  (`'2024-01-02 03:04:05'`) as Neo4j does; only the `T` separator parses.
- `vector()` integer coordinates are truncated toward zero before the
  kind's width test, matching Neo4j: `vector([127.9], 1, INT8)` returns
  `[127]` instead of raising an overflow. An out-of-range coordinate
  still overflows, and INT64's upper bound stays inclusive at 2^63 (the
  value `i64::MAX as f64` rounds up to), which the saturating cast clamps
  to `i64::MAX` (REL8-1897).
- A column alias spelled with a `__` prefix (`WITH i AS `__x` RETURN *`) is
  no longer dropped by a star projection; the column and its rows now come
  back as they do on Neo4j.
- The markdown vault's key-choice refusals — a node missing its label's
  key property, a non-string key value, a key value with no representable
  characters — now name the remedy: declare `key: true` on the label's
  node type in the vault's committed `ontology.yaml` (or `ontology.json`)
  to pin a better key property, instead of stating only the requirement.
- A function call as the map expression of a comprehension whose WHERE
  filters by label now parses and runs —
  `[x IN xs WHERE x:L2 | substring(x.p1, 0, 1)]` executes like its
  property-access and projection siblings, instead of failing with
  `expected RightBracket, got "("`. Label disjunctions in a comprehension
  WHERE keep their reading (`x:A|B AND …` still commits on operators).
- A match-mode phrase after a path variable declaration —
  `MATCH p = REPEATABLE ELEMENTS (a)-[r]->(b)` — now rejects with
  `InvalidPathModePosition` (the phrase is legal only directly after
  `MATCH`, matching Neo4j), instead of executing with relationship
  uniqueness silently lifted. The mode-first spelling
  (`MATCH REPEATABLE ELEMENTS p = …`) and the CIP-51 path modes
  (`p = TRAIL (…)`) are unchanged.
- A whole-map parameter inside a pattern an expression carries —
  `WHERE (a:L1 $props)-[:R]->(b)`, its `exists(…)` spelling, a pattern
  comprehension, a `shortestPath()` argument — now rejects with the
  parameter-use error the MATCH/MERGE clause spellings already had,
  instead of executing and filtering by the parameter's map. CREATE
  keeps the shorthand, and a literal map with a parameter value
  (`{t: $v}`) keeps executing.
- A single `|` after a label chain inside a comprehension WHERE now reads
  as the comprehension's map separator, matching Neo4j: `[x IN xs WHERE
  x:A|B]` fails with `UndefinedVariable: variable 'B' not defined`
  instead of silently returning the label disjunction's rows, and the
  operator tail (`x:A|B AND y]`) yields the same way. The disjunction
  reading survives when a later pipe in the same comprehension keeps it
  alive (`x:A|B | x.p1` is unchanged), as are the map-expression
  spellings that already worked.
- `date.transaction()`, `time.transaction()`, `localtime.transaction()`,
  `datetime.transaction()` and `localdatetime.transaction()` now return one
  instant for the whole explicit transaction, matching Neo4j, where they
  used to return the current statement's instant. `.statement()`, the
  default `date()`/`datetime()` constructors and `timestamp()` still read
  one instant per statement, `.realtime()` the wall clock per call, and an
  autocommit statement behaves as before.
- A composed `SHOW CURRENT USER` statement (for example `SHOW CURRENT USER YIELD user MATCH (n) RETURN n`) is now rejected off the system database with the same administration-command error as `SHOW DATABASES`; the standalone command still runs anywhere.
- A `point()` argument rejection now reports the GQLSTATUS Neo4j sends for its
  site (`22N20` dimension mismatch, `22N21` unknown srid or crs, `22N23`
  latitude out of range, `22N24` non-finite coordinate, `22G03` wrong type)
  beside the `Neo.ClientError.Statement.ArgumentError` code and the runtime
  stage, instead of the general `42000`.
- `duration()` with a fractional sub-second field beside a seconds field at
  or above 2^53 (for example `{seconds: 9223372036854775807, nanoseconds: 0.1}`)
  rounds the seconds as Neo4j does, so the rendered duration matches.
- A `FOREACH` body's `CREATE (n:L)-[:R]->(m)` now declares a fresh `n` that shadows an enclosing `n`, instead of relabelling the enclosing node.
- Opening a store no longer fails with `storage error: truncated WAL
  magic` when the newest WAL segment is a zero-length file: an
  interrupted rotate or store reset that left an empty segment now has
  its header completed on the next open, instead of leaving the store
  unopenable until manually deleted. Sole, closed and
  predecessor-corrupt segments still fail exactly as before, and a
  read-only open or live follower poll now refuses a mismatching short
  newest segment it previously skipped as frameless.
- A markdown vault's committed ontology now pins the schema it declares:
  `key: true` installs the enforced key constraint and labelled
  relationship endpoints install their endpoint-label constraints — both
  listed by `SHOW CONSTRAINTS` and enforced — and a write session
  checkpoints cleanly. Before, the first write checkpoint after adding the
  ontology failed with `invalid checkpoint enforced-label constraint`.
- A `DELETE` whose `MATCH` held an empty pattern it did not name (`MATCH (a:A), (b:B) DELETE a`
  with no `:B` node) deleted every node of the named label once that label crossed the
  10,000-target batching threshold; the row space is the cross product of every pattern, so an
  empty factor now yields no targets at any size. A `WITH` between the `MATCH` and the write
  that drops a matched variable (`MATCH (a:A), (b:B) WITH a DELETE a`) now declines batching
  entirely — the dropped factor still empties or scales the row space, which the batched path
  cannot see.
- `EXISTS { MATCH … MATCH … }` and `count(DISTINCT x) > 0` over two `MATCH` clauses answered
  false when only the same relationship could satisfy both clauses (relationship uniqueness
  was applied across the clauses); `EXISTS` now agrees with `COUNT`, and a `NOT EXISTS`
  feeding a `DETACH DELETE` no longer deletes the node.
- A `WHERE` comparison on a node variable repeated inside one path pattern (a cycle) dropped
  the other occurrence's labels and property map, returning rows no node satisfies and
  letting `SET` / `DELETE` act on them; every occurrence's constraints are now checked on
  every pattern engine.
- Markdown vault full-form wikilinks (`[[Label/<key>]]`) resolve at the
  label they name whenever a node carries that label as primary; a
  label also carried as an extra label by an earlier-sorted file no
  longer silently redirects the link into that file's label namespace —
  hand edits to frontmatter link lists (container rewires) survive a
  load/checkpoint cycle instead of being silently rewritten back
  (REL8-2039)
- Variant key spellings (case, Unicode normalization) in a full-form
  link resolve to the same node instead of stubbing a duplicate, a
  repeated link to a not-yet-existing target resolves to the first
  stub instead of creating a second node under the same key, and two
  bare links to one target are one relationship at load (set
  semantics); unresolved links materialize their stub under the label
  the wikilink names
- An ontology relationship `type` declared across several endpoint pairs
  (one type, several `relationships` entries — a shape the Ontology
  Graph Spec allows) no longer breaks `CALL db.ontology.apply(…)`
  (`duplicate identifying label`) or the vault-committed
  `ontology.yaml` open (where every declared pair was refused with a
  sibling entry's expected label): such a type now defines no graph
  type at all — its relationships stay writable under any labels, the
  type still seeds the vault's link vocabulary, and types declared once
  enforce exactly as before (ADR-0668, REL8-2042)
- Two node entries sharing one identifying label are refused at the
  ontology mapping with a named diagnostic (`one label, one node type`)
  instead of a late generic `duplicate identifying label` at apply; an
  entry restating an earlier entry's endpoint pair with a different
  declaration is likewise refused naming both entries
- `CALL { … } IN TRANSACTIONS OF n ROWS` no longer refuses bulk loads past
  100 000 rows: an admissible body (e.g. `CREATE`/`MERGE` per row, reads
  included — the body evaluates the batch as a unit, in pipeline order)
  now runs as one engine pass per batch — one nested-evaluation-budget
  tick per batch instead of one per row — so the per-commit WAL payload
  cap's suggested remedy works at any row count and batched bulk loads
  run markedly faster (ADR-0669).
- A bulk-batched auto-commit write no longer changes its answer with data
  size: `MATCH ()-[r]-()` writes each relationship once per orientation,
  and two relationship patterns of one `MATCH` clause keep relationship
  uniqueness, on the batched and the unbatched path alike.
- `toStringOrNull()` of a homogeneous list literal (`toStringOrNull([1, 2])`)
  now renders `'[1, 2]'` instead of failing during semantic analysis. Neo4j
  renders every list for this function, and the same value read from a
  property, parameter or variable already rendered. `toString()` keeps
  rejecting a homogeneous list literal at compile time — Neo4j's own
  static-type boundary — and a property or parameter list still renders for
  both functions.
- The HTTP Query API v2 emits Neo4j-shaped values: an entity's `elementId`
  is the ADR-0554 form `elementId()` returns (`4:rl-id:n5`), so a returned
  id can be sent back as a parameter; a point is its EWKT string
  (`SRID=7203;POINT (1.0 2.0)`); a non-finite float spells `Infinity`,
  `-Infinity` or `NaN` instead of `Inf`.
- Typed request parameters on the HTTP Query API keep their type: a
  non-finite `Float` binds a FLOAT (it bound the STRING `"Inf"`, so a
  comparison against it selected nothing) and a `Point` EWKT payload binds
  a POINT (it was rejected with a 400).
- The fulltext query syntax rejects the Lucene constructs the engine does
  not implement — grouping parentheses and field groups, ranges, regular
  expressions, the `+`/`-`/`!` clause modifiers, a quoted phrase of more
  than one term, a dangling or doubled operator, and an empty query — with
  a syntax error, where they previously returned a request-shaped wrong set
  (`(gamma OR one) AND beta` answered `one AND beta`, `alpha AND !beta`
  required `beta`). The forms `docs/reference/cypher-syntax.md` lists are
  unchanged, and a quoted term keeps working after a field prefix
  (`title:"alpha"`), which previously dropped the field.
- Chinese and Japanese text in a fulltext index is searchable by its
  words: the tokenizer emits one term per Han ideograph and per Hiragana
  character and keeps a Katakana run whole, and the `cjk` analyzer emits
  overlapping bigrams over those runs instead of sharing the standard
  tokenizer (ADR-0672).
- `db.index.fulltext.queryNodes` and `db.index.fulltext.queryRelationships`
  accept their documented optional `options` map: `skip` and `limit` page
  the ranked hits, and `analyzer` names the query-side analyzer exactly as
  `SEARCH ... WITH ANALYZER` does. An unknown key is an argument error.
- The string-literal escapes `\r`, `\b` and `\f` decode to their control
  characters, in plain strings and in interpolated literals, so `'\r'` is
  one character and a stored `'a\r\nb'` holds a carriage return; an unknown
  escape still keeps its two-character form.
- Four cross-clause reads walks and the subquery-expression stage loop each
  missed a construct: a name only a quantified group's element property map
  or dynamic label, a procedure's `YIELD … WHERE`, a `CALL (vars) { }` import
  list, or a comprehension/quantifier/`reduce` binder read from a subquery
  body keeps it live instead of failing `UndefinedVariable`, and
  `EXISTS { … NEXT … }` (plus the omitted-RETURN `COUNT { … NEXT … }`) decides
  on the whole stage chain rather than its first stage (REL8-2028).
- `ORDER BY`, `min`/`max` and `coll.sort` now read one total order over
  every value kind: maps order by size, then keys, then the values under
  them (so a null or a cross-type pair under a key decides the order
  instead of making the maps equal), points by SRID then coordinates, and
  nodes, relationships and paths by entity id. The output of a sort over
  these kinds is now ordered, `min`/`max` answer the real extremes, and
  sorting more than 20 maps no longer fails the statement with an internal
  error.
- `percentileDisc` returns the input value it picks instead of an F64
  image: an INTEGER sample answers an INTEGER, exactly, above 2^53.
- A far-year `date` (beyond year ±262142) now compares and sorts with
  in-range dates instead of answering null for `<`/`>` and keeping the
  input order.
- A cancelled statement now stops inside the contracted chain and hub-star
  kernels instead of running to the end of their expansion and row
  conversion: a CLI `--timeout` or Bolt `--query-timeout` bounds cancel-to-
  return on those kernels the way it already did on the per-row walker.
- `MATCH`-fed `ORDER BY … LIMIT` and a named `DISTINCT` now fold into their
  bounded forms instead of holding the whole input: the ordered page folds
  into the bounded top-k window and the `DISTINCT` into a first-seen pass as
  rows land, so memory scales with the page or the distinct keys, not the
  input row count. A provably empty page (`LIMIT 0`) answers without
  collecting its input. Answers are unchanged.
- A variable an earlier clause bound to null (`WITH null AS x`, a failed `OPTIONAL MATCH`) now
  matches nothing in a later pattern. On a variable-length, quantified or shortest pattern the
  engine treated the null as its own unbound placeholder and rebound it to whatever node the walk
  reached, so row counts, `EXISTS` / `COUNT { }` subqueries and the writes behind such a `MATCH`
  covered values Neo4j never matches; a `SHORTEST`/`shortestPath` with a null end now also answers
  instantly instead of enumerating every trail.
- A `CALL { … }` body with neither a scope clause nor a leading importing `WITH` now imports
  nothing, so a name its pattern binds is a new variable even when the outer row binds one of the
  same name (`MATCH (n:A) CALL { MATCH (n) RETURN count(n) AS total } RETURN total` now answers 3,
  not 1). The legacy importing `WITH`, `CALL ()` and `CALL (*)` forms are unchanged.
- Inside a `CALL (k) { … }` body, and inside a `COUNT` / `COLLECT` / `EXISTS` subquery, an
  imported or enclosing name now stays readable after a body `WITH` — a `MATCH … WHERE`, `SET`,
  `CREATE`, `REMOVE` or `DETACH DELETE` there no longer raises `UndefinedVariable` on a name other
  clauses accept.
- After a `DISTINCT` or aggregating `WITH` / `RETURN`, the variables the projection does not
  project are out of scope, so a subquery in the following `WHERE` / `ORDER BY` that re-uses one of
  those names binds a fresh variable. Relate pinned it to the dropped value — silently dropping
  groups and the writes behind them — or rejected the aggregating spelling.
- Large HTTP Query API results no longer build a JSON tree of every row
  before the first byte is written, which used about 20x the response size
  in memory; rows now encode one at a time from the engine's values.
- A `WHERE` comparison whose bound side is a subquery — `p.flag = EXISTS { … }`
  or `a.prop = COUNT { (b)… }` — no longer evaluates the subquery before
  the pattern's variables are bound and serves the result as an index
  seek. The EXISTS form kept only rows where both the comparison and the
  subquery held (a subquery with a free imported name matches anything,
  yielding `true`); the COUNT form returned 0 rows whenever the planner
  expanded the other pattern first (the free name made the count cover
  the whole side). Both now compare the value the subquery yields for
  each row.
- `valueType()` over a list mixing flat and nested list elements rendered the nested member ahead of the flat one (e.g. `valueType([1, [], [2, [null]], [2.0, 2]])`); the flat member now sorts first, matching Neo4j's canonical order in either input order.
- `isWasmTrap` (the WASM bundle's trap classifier) now recognizes Firefox's
  stack-overflow wording (`too much recursion`) and the `recursive use of an
  object detected…` error an overflowed instance throws on its next call, so
  a host following the documented contract replaces the dead instance instead
  of continuing to use it. Previously both were classified as non-traps on
  Firefox (and on any host that did not stop at the first trap), leaving a
  broken instance in service. The classifier's boundary is now explicit:
  only Error values are classified — a non-Error value never came from the
  bundle and is never a trap (previously a raw string whose text matched a
  trap wording classified as a trap).
- List and map literals are charged to the per-allocation expression
  budget: a query-sized literal (bounded by the query-text cap, so up to
  hundreds of MB of allocation) now refuses under a small expression
  memory limit instead of allocating silently.
- `randomUUID()` no longer panics in the WASM build: the UUID's timestamp
  now comes from the same JavaScript-backed clock as `datetime()` and
  `timestamp()` instead of Rust's unimplemented `std::time` on
  `wasm32-unknown-unknown` (REL8-2001).

### Notes

- Breaking (pre-1.0, ADR-0634): installed bash-kit extensions parse the
  MCP tool-result member order and must be regenerated after upgrading
  (`relate extension init` again, or reinstall from the first-party
  channel) — the mount now serializes `{"type":"text","text":…}` as
  documented. Recordings are unchanged: map literals and entity
  properties keep their code-point key order, now sorted explicitly at
  the decode boundary. HTTP notification entries and the MCP tool result
  serialize in the Neo4j member order their specs document. The markdown
  vault's parse boundary now sorts frontmatter object keys explicitly —
  the canonical value form ADR-0406 always specified, previously
  inherited from serde_json's sorted map — so the link sort/dedup key
  and rendered files stay spelling-independent.
- The macOS CI lanes (`os-smoke`, `swift`) run on the org's
  `macos-5-core-arm64` runner instead of the free-tier `macos-latest`;
  `scripts/check-os-matrix.py` now guards both labels via per-OS
  runner-label families.
- The never-sealed adjacency seal floor adapts: a chunk whose delta length
  held across a checkpoint interval now seals at 8 hops instead of the
  32-hop knee (ADR-0635), so a long-running store's steady mid-degree
  chunks fold instead of staying delta. The delta chunk stride grows 32 to
  40 B, and the Small memory shape's pins and the loadtest logical bytes
  move with it — the committed envelopes re-freeze through the ADR-0071 CI
  dispatch.
- The adjacency-payload checkpoint experiment (#621, REL8-1256) was
  removed from main before any release cut on its measured verdict: the
  parquet-row payload never paid at any measured store size (10M
  mid-degree: 17% open win against a recurring per-checkpoint penalty),
  and the cost sits in the parquet column layer in both directions. Its
  env vars (`RELATE_ADJACENCY_PAYLOAD`,
  `RELATE_ADJACENCY_PAYLOAD_MIN_RELS`) never shipped; the measurement
  record lives on REL8-1256 and the code is recoverable from the revert
  commit and PR #621.
- ADR-0372's Later-references note records the 2026.10.1 re-probe: the
  serving-pair conflict rule the ADR set is parity with current Neo4j,
  which now accepts the non-serving coexistence (a FULLTEXT index beside
  existence, type and uniqueness constraints and a graph type's
  `STRING NOT NULL` property, in both creation orders). Records and a
  parity pin test only — the engine behavior is unchanged since the
  serving-pair narrowing.
- CI: the spec-harness lane is now a required regression gate (ADR-0661) — a pull request fails when a scenario fails that the machine-written baseline in the private harness repository does not already carry as failing. The baseline refreshes on every merge to main by construction (a fix-N-break-N swap is red; the passing number cannot go stale), and each PR run checks out the harness at the revision the baseline records, so upstream corpus churn never reds an engine PR. The traffic-light coverage report is unchanged; scenario ids and corpus paths never render in this repository.
- New report-only CI lane: the REL8-211 load ground truth (1M nodes + 1M rels through one `UNWIND ... CREATE`, 3 rounds on a fresh store) now runs on the loadtest runner class for every ready PR, every `main` push, and on-demand dispatch, reporting execute/wall/user/RSS per round in the job summary (`scripts/load-perf.sh`; `make load-perf` runs the identical measurement locally). Reporting only, never a merge gate (the sqlite-gate rule, ADR-0482 §4): the point is a clean-host number on every PR instead of one-off readings from a shared dev box — the 2026-11-23 re-measure never found a load window under 4 in 4.75 hours.
- Toolchain: the workspace moves to Rust 1.99.1 (MSRV 1.99, ADR-0671,
  superseding ADR-0443). Pins, Sonic and baseline images, and the wasm
  toolchain (wasm-bindgen 0.2.130, wasm-pack 0.15.1) move together; every
  frozen loadtest envelope re-freezes with the `rust:1.99-bookworm`
  environment class in the stacked re-freeze PR.
- The baseline images' digest pins have one home (`scripts/baseline-env.sh`,
  read by name via `--print-image build|run`): the ceremony no longer carries its own
  floating defaults (which is how the memory lanes drifted off the pinned
  class while the make-driven lanes stayed on it), the Dockerfile's ARG
  defaults are gone so a standalone build fails loudly, and the fingerprint
  stamp no longer fabricates a floating image default. The run image is
  re-pinned to the dated tag `debian:bookworm-20261123-slim@sha256:e67eeead…`.
- Revised the preview-gated `db.ontology.*` procedure family's contract
  (ADR-0667; behind the `RELATE_PREVIEW=ontology` opt-in);
  `SHOW PROCEDURES` renders the current signatures under the opt-in.
- Cleared the open CodeQL alert backlog: 43 alerts fixed in code (least-privilege workflow `permissions:`, assert messages that print types instead of values, two ReDoS-prone regexes rewritten), 37 dismissed with per-alert reasons. Maintainer record, not release-notes material.
- A nightly `baseline-image-drift` cadence compares the pinned baseline
  images with Docker Hub and files, or comments on, one issue per moved
  image — Debian republishes `bookworm-slim` every 1–3 weeks,
  security-driven, so a drift is a re-pin candidate rather than a failure.
  The pin grammar (`repo:tag@sha256:<64 hex>`) gets one home
  (`scripts/baseline-pin.sh`), shared by the drift check, its test and the
  pins guard.
- Release tooling: the Windows signing leg preflights its DigiCert
  credentials with `smctl healthcheck` before signing and classifies the
  report (`scripts/check-smctl-healthcheck.sh`), so a failed client
  certificate surfaces as the secret to fix instead of DigiCert's bare
  sign-time 403; the echoed report redacts the API-key and
  client-certificate-password lines.
- Release tooling fix: the x86-64 baseline ISA gate accepts the pinned
  build container's note-less baseline link under an explicit
  `--pinned-toolchain` vouch — the container's rustc+gcc link emits no
  "x86 ISA needed" ELF property note at baseline, so the gate's
  note-must-exist arm had refused every release build — and the lane also
  pins `-C target-cpu=x86-64` explicitly. A note listing
  x86-64-v2/v3/v4 still fails the release.
- Release tooling fix: the Windows signing preflight's smctl digest
  check no longer refuses a matching digest on Git-Bash runners —
  MSYS-mangled `sha256sum` output carried a leading backslash, so the
  v1.3.0 release run's windows leg failed before the credentials
  healthcheck could run. The digest is now read as the first 64 hex
  characters of the stream.
- Release infrastructure: the repository signing keypair was rotated —
  the first key's private half was never stored, so the APT/RPM
  repository lanes failed closed on their first real run. The new
  public half is committed; the private half lives as the
  `REPO_GPG_KEY` secret with an owner custody copy.
- Release tooling fix: a tagless re-cut no longer wedges the changelog.
  The fragment collector merges a pool section into an `[Unreleased]`
  heading a prior cut already parked entries under (idempotently — an
  entry the section already carries verbatim is skipped), and the
  rotation merges a populated `[Unreleased]` into the existing version
  section instead of skipping — the state that refused the v1.3.0
  re-dispatch ("contributes a 'Notes' section [Unreleased] already
  carries") now completes: all six pending entries landed in the
  v1.3.0 section with `[Unreleased]` emptied.

## [1.2.0] — 2026-11-20

### Added

- Mistral Vibe joins the `relate skill install` agent catalog. A machine
  with `~/.vibe` gets a `vibe:` row in `relate skill list`, and
  `relate skill install --agent vibe` (or a bare `relate skill install`,
  which targets every detected agent) writes the skill bundle to
  `~/.vibe/skills/relate` — detection, install, `skill check` drift
  detection and the `relate upgrade` refresh treat it like every other
  agent.
- `EXPLAIN` warns with `01N60` when the statement references a parameter
  the caller did not supply, one notification naming every undefined
  parameter — `EXPLAIN RETURN $foo` reports `The undefined parameter(s)
  $foo prevent plan reuse.` A fully supplied statement warns nothing.
  `PROFILE` and the plain path are unchanged: both refuse the statement
  with the ADR-0308 error instead, and `EXPLAIN` keeps planning without
  parameter values, as in the reference server.
- New .NET client `Relate.Net` under `clients/dotnet` (ADR-0625): an
  embedded C#, F# and Visual Basic API over the typed C ABI v2, with
  disposable databases, connections and transactions, typed parameters,
  graph and temporal values, result metadata and structured errors. CI
  builds the native library from the same checkout and runs the
  three-language tests on Linux, macOS and Windows.

### Changed

- `EXPLAIN`/`PROFILE` plan trees show display-only child steps under an
  index-seek-started `MATCH` — the seek step plus one `Expand` step per
  hop, in the CLI's plan table and as fused-flagged children in the
  structured plan (Bolt `queryPlan`/`profiledQueryPlan`, HTTP v2, the
  CLI's machine modes). Execution is unchanged: the clause stays the
  executed unit; consumers that require per-operator metrics skip the
  children.
- `MATCH (n:L) RETURN n.p, count(*)` and the min, max and `count(n.p)`
  aggregates over one labeled property now answer from the existing
  `(L, p)` index instead of scanning every node of the label — the
  `group_by_age` query of the SF0.1 latency suite drops from 17.3 ms to
  6.2 ms. Results are unchanged: whenever the index cannot serve the
  answer exactly, the aggregate falls back to the scan's exact answer
  (ADR-0611).
- Two parameter-name spellings Neo4j accepts now plan and run: the
  backtick-quoted name (``$`p1``, ``$`p 1``) and whitespace between `$`
  and the name (`$ p2`) — both previously failed at the lexer with
  `InvalidParameterName`. Every `$name` render now goes through one
  canonical quoting policy, so two different parameter names can never
  collide in a plan-cache key; `$ €`, a bare `$` and `$ (x)` keep their
  rejections.
- Dense id-span stores reserve the smaller of a 1.5-growth ladder rung
  and the old power-of-two doubling, and the memory floor charges
  exactly that reservation — the worst-case slot slack in a restored
  store drops from below 2× to below 1.5× (ADR-0617).
- A constraint, index or database can now be literally named `null`:
  `CREATE CONSTRAINT null …`, `CREATE INDEX null`, `DROP CONSTRAINT
  null`, `DROP INDEX null`, `ALTER DATABASE null` and
  `SHOW DATABASE null` parse and run, as in Neo4j. String-literal names
  and the continuation keywords stay rejected.
- Redundant parentheses around a projection item no longer change its
  meaning: `WITH (n)`, `WITH DISTINCT(n)`,
  `RETURN DISTINCT(n.p1) ORDER BY n.p1` and `GROUP BY (a)` now behave
  exactly like their unparenthesized forms — alias rules, ordering under
  `DISTINCT`, grouping keys and exemptions, `CALL` imports and the
  rendered column names — as Neo4j treats them. A property access keeps
  Neo4j's verbatim column name (`(n.p1)` names its column `(n.p1)`), and
  no restriction is loosened: every pinned refusal keeps its verdict.
- The Java client now publishes to Maven Central by default from a
  Publish-to-registries workflow dispatch, over a repaired natives gate
  (the `release` environment still gates the credentials, and
  `autoPublish=false` still leaves the Central Portal release in hand;
  uncheck `maven` to publish only the other registries).
- Cypher text may carry `\uXXXX` unicode escapes in the whitespace
  between tokens and in identifier text — `\u2028` between two tokens
  reads as whitespace, `\u0041` as the identifier `A` — matching the
  reference server's decoding. Parameters, numbers, comments and
  backtick names keep their rejections: an escape cannot spell a
  parameter name or any other token (ADR-0619).
- A fixed-length clause entered by two or more rows now runs on the
  frontier kernel, one run per entering row, instead of falling to the
  per-row walker — the walker enumerates trails, exponentially on a
  dense cyclic component. A single row whose run declines at run time
  still drags the clause to the walker.
- A checkpoint reopen now decodes and installs across all cores — one
  Parquet reader per row-group span, a slice-based bulk install that
  reads rows in place — so reopening a large store drops from 1225 ms
  to 461 ms on the measured fraud shape (2.66×; 1.36× on a shape whose
  restore work was already sharded). Restore rows are read in place and
  installed in bounded slices, so peak restore memory is
  `max(rows, graph)`, not `rows + graph`.
- Every release now publishes the Java client to Maven Central
  automatically through the release pipeline, and the publish profile
  gains a dry run that rehearses it against `main` without uploading.
- The engine's sidecar directory inside a store is `.relate/`, not
  `.cypherlite/` (the schema-files mirror moves with it): a writable
  open adopts an existing store in place with one directory rename,
  run as the last step before the lease so an open refused by any
  earlier check never renames the user's directory — natively, and
  through a caller-supplied `Vfs` (`Database::open_vfs`,
  `StoreTarget::from_vfs_with_codec`) the same way. A read-only open
  never adopts: a store still carrying the legacy `.cypherlite/`
  markdown sidecar refuses closed, naming the one writable pass that
  adopts it, and a legacy `.cypherlite/` without the manifest (a
  classic store's schema mirror alone) is inert and opens unchanged.
  The lock and writer marker files keep their names.
- `USING RANGE INDEX n:L1(p1)` now parses and validates like the plain
  `USING INDEX` hint, as in Neo4j: the hinted variable, label and WHERE
  predicate pass the same fulfillability checks (42N62/42N76), and the
  plan-time 01N31 warning names the hint as written
  (`'RANGE INDEX :L1(p1)'`). The hint still steers nothing — Relate's
  planner is not cost-based, so the kinds differ only in the rendered
  spelling.
- Label expressions now parse in every node pattern a query can write,
  not only MATCH patterns: a `WHERE` pattern predicate
  (`WHERE (a:L1|L2)<-[:R]-(b)`) and a pattern comprehension's leading
  node (`[(x:L1&L2)-[:R]->(y) | y]`) accept the full grammar — `|`, `&`,
  `!`, `%`, parenthesized groups, colon-chains and dynamic atoms — as
  Neo4j does. Both positions previously failed at the parse: the
  predicate read as a parenthesized `a:L1|L2` the relationship then
  broke, and the comprehension read as a list literal (ADR-0626).
- A filtered list comprehension's map expression may now be a map
  projection: `[n IN nodes(p) WHERE n:L1 | n{.p1}]` keeps the WHERE's
  label predicate and projects each surviving element through `n{.p1}`,
  as in Neo4j. The `|` was previously eaten by the label disjunction
  (`n:L1|n`), leaving the projection's `{` an unexpected token; a
  genuine disjunction with no map expression (`[m IN list WHERE m:A|B]`)
  keeps its reading.
- `SET n.p1 = EXISTS((n)-[:R]->(:L2))` now plans, executes and stores the
  predicate's boolean per row, as in Neo4j: a SET value accepts the same
  pattern-expression positions a projection does — the `exists(<pattern>)`
  argument, a comprehension's WHERE filter, and predicate positions
  (`NOT`, boolean operands, a `CASE WHEN` condition). A bare pattern as
  the value (`SET n.p1 = (n)--()`) keeps its rejection with the SET
  spelling.
- Property access on an aggregation result now plans and evaluates, as
  in Neo4j: `RETURN max(n.p1).p2` and `RETURN collect(n)[0].p1` treat a
  property whose target carries an aggregation as part of the
  aggregating expression instead of a non-grouping reference — the
  aggregate folds first and the property applies to its result (a
  node-typed `collect(n)[0].p1` reads the node's property; a scalar
  result keeps the existing property-on-scalar type error). A genuinely
  non-aggregated leaf beside the property (`max(n.p1).p2 + n.q`) keeps
  its grouping-key rejection.
- Aggregations grouped by a relationship's property with a selective
  predicate on the start node — for example `MATCH (e:Entity)<-[r:RESOLVED_TO]-(m:Mention)
  WHERE e.id IN $seeds RETURN e.id AS ent, r.method AS method, count(m) AS n` — no
  longer scan every node of the start label and walk every one of its
  edges: the predicate's seeks now answer the fold's start scan, walking
  only the sought nodes' adjacencies. Results are unchanged — every
  predicate still applies on the fully bound row.
- A GQL type predicate inside a comprehension's WHERE filter now leaves
  the trailing `|` to the comprehension's map separator, as in Neo4j:
  `[k IN keys(n) WHERE n[k] IS :: STRING | k]` plans and runs (a genuine
  `IS :: STRING | INTEGER` union inside the filter still parses
  greedily), and every `IS [NOT] ::` / `IS TYPED` / bare `::` spelling
  works in list, pattern, and CIP-272 map comprehensions.
- `USING TEXT INDEX n:L1(p1)` now parses and validates like the plain
  `USING INDEX` and `USING RANGE INDEX` hints, as in Neo4j: the hinted
  variable, label and WHERE predicate pass the same fulfillability
  checks (42N62/42N76), and the plan-time 01N31 warning names the hint
  as written (`'TEXT INDEX :L1(p1)'`). The hint still steers nothing —
  Relate's planner is not cost-based.
- A pattern predicate inside a quantifier's WHERE (`all`, `any`, `none`,
  `single`) is now accepted in WITH/RETURN projections and SET values,
  as in Neo4j: `RETURN all(x IN $p1 WHERE (:L1 {p1: x})<-[:R]-(:L2
  {p1: $p2}))` evaluates the pattern per element; bare pattern
  projection items and patterns in value subexpressions keep their
  rejections.

### Fixed

- EXPLAIN of a long clause chain (roughly 249+ chained clauses) no
  longer panics the plan-wire walk (`plan wire node is a map, got
  Null`): the plan tree is engine-produced metadata, so its crossing to
  the wire form no longer rides the ADR-0462 value-nesting depth cap
  (ADR-0628); the cap still governs runtime data values.

### Notes

- The 1.1.0 Swift entries were misfiled under [1.0.2] by their pull requests and moved to their release (ADR-0618).
- The shortest-route fan, anchor, selector and class-walk work landed as consolidation campaigns — no user-facing change (#499, #497).
- The PR cycle is now stated as one loop in the repository's agent contract, the ready flip the agent's own signal and the merge a separate authorization (#525).
- The decision-record corpus is now a queryable markdown vault (ADR-0621), and the adr-numbers CI gate reads the frontmatter `claim:` mint proof from every added ADR.
- Changelog entries now arrive as `.changes/` fragment files — one per
  pull request, named `<PR number>-<slug>.md` — collected into the
  version section at the release cut; a pull request no longer edits
  CHANGELOG.md (ADR-0627).
- The Linear workspace was renamed LABS → REL8: REL8-NNNN is the ticket-id
  spelling, an old LABS-NNNN reference means REL8-NNNN, and the
  ADR-number and release-notes reference checks refuse both spellings.

## [1.1.0] — 2026-11-17

### Added

- Swift: managed asynchronous access. `try await db.read { tx in … }` and
  `try await db.write { tx in … }` run a synchronous body off the caller's
  thread on connections the database owns (one writer, up to
  `Options.maxReaders` readers), with single-statement forms and
  `checkpointInBackground()`. A poisoned pooled connection is replaced.
- Swift: `Database.setTraceHandler` reports every statement with its
  timings and parameter names, not values (its statement text holds any
  literal spliced into it, and its error may quote a value), and every
  statement is an `os_signpost` interval. `Database.commits()` is an
  `AsyncStream` of
  committed writes with their bookmark, summed counters and the tags the
  writer attached (`db.write(tags:)`, `transaction(tags:)`).
- Swift: live values. `Database.values(tags:_:)` is a stream of what a
  read returns, now and again after each commit that may have changed it;
  `@LiveQuery` is the same observation as a SwiftUI property, reading the
  database set with `.relateDatabase(_:)`.
- Swift: `Database.defaultStoreURL(named:)` and
  `Database.provision(at:from:)` for seeding an app's store from its bundle,
  and `Migrator` for idempotent schema statements plus versioned steps.
- A guide, "Relate in an iOS app" (`docs/guides/ios-apps.md`), and the
  `examples/ios-snotel` app moved to live queries and the asynchronous,
  typed Swift API.
- Swift: bridges between `CypherValue` and platform types.
  `Foundation.Date` to and from `DATETIME`, `LOCAL DATETIME` and `DATE`;
  `Swift.Duration`; `[Float]` and Core ML arrays to `FLOAT32` vectors;
  points from a latitude and longitude or a `CLLocationCoordinate2D`.
  The bridges check their input and refuse, with `invalidParameter`, a date
  outside the years -999,999,999 through 999,999,999, a UTC offset beyond
  18 hours, date components that are not a calendar day, a duration beyond
  `Int64` seconds, a latitude or longitude off the globe, and a vector with
  a non-finite coordinate or more than 4,096 coordinates.
- Swift: `CypherValueConvertible`, so parameter dictionaries take Swift
  values (strings, numbers, optionals, arrays, dates, raw-value enums)
  without wrapping. A `QueryResult` is a collection of `Record`s with strict
  typed accessors (`record.get("title", as: String.self)`), plus `single()`
  and `scalar(as:)`. `QueryResult` is `Equatable`.
- Swift: `Statement`, a value holding statement text and parameters. As a
  string literal it binds interpolated values as parameters
  (`try conn.run("MATCH (b {key: \(key)})")`), with `\(identifier:)` and
  `\(raw:)` for what is not a value.
- Swift: `CypherValueEncoder` and `CypherValueDecoder`. An `Encodable`
  model binds as a map; rows, nodes and relationships decode into
  `Decodable` types (`result.decode(Book.self)`).
- Swift: `Connection.transaction(retries:_:)` re-runs its body on a
  retryable conflict; `Connection.read(_:)` runs a consistent snapshot that
  is always rolled back; `runInTransaction(_:retries:)` runs a list of
  statements all-or-none; `Connection.isPoisoned()` probes for a poisoned
  handle.

### Changed

- A shortest-path endpoint whose `WHERE` no index serves (`WHERE b.id + 0 =
  7`, a function over the property) is now listed by scanning its label with
  that predicate, and the pair search runs for the few matches, instead of a
  search that reaches every node and builds a row and a path for each. On a
  1.6M-node social graph `SHORTEST 1 (a {id: …})-[*..6]->(b) WHERE b.id + 0 =
  …` drops from 16 s to 0.5 s, the cost of the same predicate in a separate
  `MATCH`. Results are unchanged; a predicate matching more than 16 nodes, a
  nondeterministic one, one that reads another variable, or one that raises
  keeps the earlier plan.
- `SHORTEST k` (k above 1), `SHORTEST k GROUPS` and `ANY k` between two
  fixed endpoints now walk the trails one length class at a time instead of
  enumerating every trail up to the hop bound, so a bounded pair query that
  never finished on a social graph answers in milliseconds. Results are
  unchanged; a count selector with one open end still enumerates. A start
  with a large neighbourhood is no longer scanned neighbour by neighbour:
  the walk reads its steps near the end from the distance ball, and a full
  top-k heap rejects a worse trail before building it.
- Swift: `QueryResult.records` returns `[Record]` instead of
  `[[String: CypherValue]]`. Reading a record by column name
  (`record["name"]`) is unchanged; `record.dictionary` is the old form.
- Swift: `RelateError` has two new cases, `unexpectedResult` and `misuse`;
  an exhaustive `switch` over it needs them. `QueryResult.scalar()` now
  throws `unexpectedResult`, rather than `decoding`, for a result that is
  not one row and one column.
- Swift: a `transaction(_:)` body receives a `Transaction` instead of the
  `Connection`. A body that only runs statements on its parameter compiles
  unchanged; one that called `begin`, `commit`, `rollback` or `setNamespace`
  on it does not.

### Deprecated

- Swift: `connect(namespace:)` and `setNamespace(_:)` taking a namespace
  name as a `String`. The namespaces are fixed; pass a
  `DatabaseNamespace`.
## [1.0.2] — 2026-11-14

### Added

- Swift: `Database(url:readOnly:)`, `connect(namespace:)` and
  `setNamespace(_:)` taking the typed namespace, and error predicates on
  `EngineError` (`isConstraintViolation`, `isSyntaxError`,
  `isMissingParameter`, `isWriteConflict`, `classification`) plus
  `RelateError.isRetryable`.

### Changed

- `fs-to-graph` commits each rows record as its own transaction instead of
  one transaction around the whole import (ADR-0602): an import whose
  total payload exceeded the 64 MB WAL record cap (a large checkout at
  default flags) no longer fails at commit with nothing landed — every
  bounded batch commits as it lands. A failed import now keeps the
  batches that already committed, and re-running the same command
  completes it; a session's bounds are the per-call caps (1000 rows /
  8 MB per rows record) and the store's live-graph limit — the whole-run
  stream cap applies to whole-import framing only (ADR-0598).
- A `MATCH`-clause `WHERE` that reads the path (`length(p)`, `relationships(p)`,
  a relationship variable) now filters the selected paths afterwards for the
  keyword shortest selectors (`SHORTEST 1`, `ANY SHORTEST`, `ALL SHORTEST`,
  `SHORTEST 1 GROUPS`), as Neo4j does; it no longer promotes a longer path
  that satisfies it. `shortestPath()`, `allShortestPaths()` and inline
  `WHERE`s are unchanged (ADR-0600).
- The `system_ontologies` namespace is now visible only under
  `RELATE_PREVIEW=ontology` (ADR-0593), the same preview row that gates the
  `db.ontology.*` procedures (ADR-0378). Without the opt-in the namespace
  is invisible: `SHOW DATABASES` lists the two Community Edition rows, and
  `USE system_ontologies`, session connect (`--namespace`, the client
  `connect`/`setNamespace` APIs, Bolt's `db` routing) and
  `ALTER DATABASE system_ontologies` all fail with the site's ordinary
  unknown-database rejection (`Graph not found: system_ontologies`,
  42N00) — never the authored preview error. With the opt-in set, the
  namespace is visible and behaves exactly as before (ADR-0229: not
  queryable, only the administration commands run from it). Stored
  databases are unaffected: the durable catalog row stays and the listing
  returns when the opt-in is set.
- Swift: the result-metadata types are renamed so they no longer collide
  with Apple's. `Notification` is now `QueryNotification` and `Namespace`
  is now `DatabaseNamespace`; both old names are removed, a source-breaking
  change for code that spelled them. `Severity` and `Category` are now
  `NotificationSeverity` and `NotificationCategory`, with deprecated aliases.
- Swift: calls that can only fail with the package's own error are
  `throws(RelateError)`.

## [1.0.1] — 2026-11-12

### Added

- `SECURITY.md` at the repository root: the vulnerability reporting
  channel, the supported-surface scope, and the security allowances the
  project accepts.

## [1.0.0] — 2026-11-11

### Changed

- Opening an `s3://` URI reports that object storage belongs to clients
  implementing embedded Relate.

### Removed

- CDC replication slots. `register_cdc_slot`, `ack_cdc_slot`,
  `drop_cdc_slot`, `cdc_slots`, `cdc_records_after`, and
  `set_apply_only` / `apply_only` are gone, along with `cdc/slots.json`.
  Checkpoint recycle no longer waits on a consumer ack (ADR-0574).

## [0.1.3] — 2026-11-11

## [0.1.2] — 2026-11-09

## [0.1.1] — 2026-11-09

## [0.1.0] — 2026-11-09

### Initial release

First release of Relate — the embedded, in-memory property graph engine
with an openCypher query contract, WAL + snapshot durability, and Bolt
serving. See the README for the full surface list.

[Unreleased]: https://github.com/relatedb/relate/compare/v1.7.0...HEAD

[1.7.0]: https://github.com/relatedb/relate/compare/v1.6.0...v1.7.0
[1.6.0]: https://github.com/relatedb/relate/compare/v1.5.0...v1.6.0
[1.5.0]: https://github.com/relatedb/relate/compare/v1.4.0...v1.5.0
[1.4.0]: https://github.com/relatedb/relate/compare/v1.3.0...v1.4.0
[1.3.0]: https://github.com/relatedb/relate/compare/v1.2.0...v1.3.0
[1.2.0]: https://github.com/relatedb/relate/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/relatedb/relate/compare/v1.0.2...v1.1.0
[1.0.2]: https://github.com/relatedb/relate/compare/v1.0.1...v1.0.2
[1.0.1]: https://github.com/relatedb/relate/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/relatedb/relate/compare/v0.1.3...v1.0.0
[0.1.3]: https://github.com/relatedb/relate/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/relatedb/relate/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/relatedb/relate/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/relatedb/relate/releases/tag/v0.1.0

[Unreleased]: https://github.com/relatedb/relate
