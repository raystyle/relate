---
name: relate
description: Relate is an embedded openCypher graph database, and this is its Python package (import relate). Use this skill when writing Python code that creates, queries, or embeds a local graph database with Cypher — connecting, parameters, transactions, result handling (records, DataFrames, Arrow, graph extraction), and visualization.
---

# Relate (Python)

Relate embeds a full openCypher engine in-process (Rust core, PyO3
extension; no server, no subprocess). `pip install relate-db` —
`import relate`. Databases are a local directory, `:memory:`, or a
`.rl` file. One writer process per database.

## Connect and query

```python
import relate

db = relate.connect("./mydata")           # or ":memory:" / "./task.rl"
db.execute("CREATE (p:Person {name: $name})", {"name": "Alice"})
for row in db.execute("MATCH (p:Person) RETURN p.name AS name"):
    print(row["name"], row.name)               # dict access and attribute access
db.close()
```

Parameters are `$name`, passed as a plain dict with string keys
(ADR-0219; ADR-0747): `uuid.UUID` binds the UUID kind and results return
`uuid.UUID`; `bytes`/`bytearray` as the byte array (returned as `bytes`), tuples as lists, and
dicts are always maps — a `{"srid": …, "x": …, "y": …}` dict is NOT
silently turned into a point; pass `relate.Point(srid, x, y)` or use
`point($coords)` in Cypher. Non-dict params or non-string keys raise
`relate.ProgrammingError`, and so does a statement that references a
parameter missing from the dict (`ParameterMissing: Expected
parameter(s): <names>`) — pass `None` for null, never omit the key.
Transactions:
`db.autocommit = False`, then `db.commit()` / `db.rollback()` — closing
with an open transaction rolls back. `db.commit()` returns the
transaction's bookmark (`relate:<n>`, the engine's commit sequence,
increasing per store; `None` if nothing was written); an auto-commit
write's bookmark is `cursor.consume().bookmark`. Read-only access (multiple readers
per database, no writes or checkpoints):
`relate.connect(path, read_only=True)` — the store must exist. Readers
share a **directory** store with one writer; a `.rl` bundle admits one
process at a time, so a reader beside a live writer fails `OperationalError`
(`storage locked: <path>`).

Create mode (keyword-only, ADR-0890): `relate.connect(path,
create="must_exist")` never creates — a missing store raises
`OperationalError` (`kind "StoreNotFound"`, never an empty store minted
by the read); `create="must_not_exist"` creates only (`kind
"StoreAlreadyExists"` when the store is there; of concurrent first
opens exactly one wins). Default `"if_missing"` keeps the
adopt-or-create behavior; an unknown value is a `ProgrammingError`.

Preview opt-in (keyword-only, ADR-0719, ADR-0931): `relate.connect(path,
preview="ontology")` / `relate.Database(path, preview="ontology")` —
a comma-separated feature-name list, the same grammar as
`RELATE_PREVIEW`, unioned once at the open with the variable and the
store's `relate.yaml` `preview:` list; an unknown preview feature name
warns on stderr and is ignored while valid names still take effect;
the opt-in survives `reset()`.

`.rl` bundle bytes (ADR-0835): `relate.Database.open_bytes(data)` —
`bytes`/`bytearray`, the exact contents of a `.rl` file — is the
ephemeral grammar: a read-only view with no file touched, writes refuse
(`WriteOnReadOnlyAccessDatabase`), `reset()` refuses
(`NotSupportedError` — the bytes are released once loaded, the view
stays usable). `relate.Database.clone_from_bytes(data, dest,
to_snapshot_format=None)` is the durable grammar: a new store at `dest`
(`.rl` suffix = bundle, else directory; refuse-if-exists; source codec
kept unless transcoded) — then `relate.connect(dest)` opens it
writable. Malformed bytes raise the engine's storage error (`not a
Relate .rl bundle`), never an empty database, and a refused clone never
creates the destination.

## Result handling

Every row is a `Record` — a `dict` with read-only attribute access,
`.data()` (Neo4j-driver form: nodes/relationships become property dicts, paths
alternate node dicts and relationship types), `.to_dict()` (JSON-ready and
lossless: nodes keep `id`/`element_id`/`labels`/`properties`, relationships
add `type`/endpoint ids, paths are `{nodes, relationships}` — use this for
text2cypher output), and column-ordered `.keys()`. The cursor carries the Neo4j
driver's conveniences: `single()` (exactly one row or `ResultNotSingleError`),
`peek()`, `fetch(n)`, `data()`, `keys()`, and `consume()` — a
`ResultSummary` with the mutation counters, resolved namespace, query
type, `bookmark` (`relate:<n>` after an auto-commit write, else
`None`), `elapsed_ms` (engine-reported statement elapsed, ADR-0221) with its
`parse_ms`/`plan_ms`/`execute_ms` phase split (ADR-0491 — the PARSE /
PLAN / EXECUTE sub-windows of the total, answering where a slow statement
spends its time), its `plan_cache` outcome (LABS-1120 — `"hit-template"`,
`"hit-raw-fastpath"`, `"replan"`, `"miss"`, or `"bypassed"`, explaining
a hit's near-zero `parse_ms`), and
`notifications` — the engine-native query-notification list (ADR-0363;
empty on a plain run, populated by `EXPLAIN`/`PROFILE`) — and `plan`, the
structured `relate.plan/v1` document (LABS-370, ADR-0381; `None` on a
plain run): the operator tree with per-node estimates (`estimated_rows`, and
`estimate_provenance` — `measured`, `sampled`, `statistic` or `defaulted`, the planner
ladder level behind it, `None` exactly when there is no estimate), PROFILE metrics
(including the read-kind mix, the seek/walk phase times, the cumulative
`total_time_ms`, the arm's `loops`, the walk's start, `batched` —
whether the operator ran the batch scan/filter/project chain, and
`zone_skips` — how many conjunct-batch evaluations that chain's filter
provably replaced with the correct empty survivor set via the chunk's
derived per-column min/max zone, and — only when a memo was probed —
`memo`: `{probes, hits, inserts, refused, bytes, disabled_count}`, the
expression-memo counters, `kinds` on the root; and, each only when its
operator ran, `vector_scan` — `{value_scan, companion, filter_first}`, which
path served a vector search, so `value_scan: 1` means the companion declined
to the exact sweep and `companion: 1` the binary companion (on by default for a
BINARY-quantized index; `RELATE_VECTOR_COMPANION=off` sends it back to the
exact paths); `filter_first: 1` beside `value_scan: 1` or `companion: 1` marks a
filtered search the filter-first pre-filter served (ADR-0894) — the exact
sweep's fused arm or the companion's survivor-mask arm (ADR-0893) —
`fulltext_scan` (`{postings_read, docs_scored, corpus_warm, corpus_built, corpus_cold,
corpus_rebuilt, corpus_statement_built, corpus_delta, corpus_documents, build_enumerate_ms,
build_read_tokenize_ms, build_assemble_ms}`, ADR-0897, ADR-0930: warm serve vs
cold / rebuilt / statement-built corpus, or `corpus_delta` (an exact-term hit
ranked from the stale corpus plus the edited documents, no build), with the
build's documents and phase times, all `0` when no build ran), `combine` on a `COMBINE` operator (`{fused_entries, fused_bytes,
sources: [{source, kind, index, candidates, vector_scan | fulltext_scan}]}`:
each source's own serving path and counts; EXPLAIN marks a
filter-first-eligible vector source `(filter-first: eligible)` inside the
`COMBINE (…)` details), `expand_into` and `hash_join`) and the
operator's remedy-bearing warnings. Reach for `summary.plan` when a query is slow:
the `actual` numbers and the warnings name the operator to fix.
`cursor.description` type codes come from the engine-reported column
types (ADR-0224): `STRING`/`BINARY` map to themselves,
`INTEGER`/`FLOAT`/`BOOLEAN` fold into `NUMBER`, `DATETIME`/`DATE`/`TIME`
fold into `DATETIME`, and graph, spatial, list, map and duration columns
— plus `ANY` (empty or `Null` first row) — report `None`.

```python
cur = db.execute("MATCH (p:Person) RETURN p.name AS name, p.age AS age")
cur.to_arrow()   # pyarrow.Table — pip install relate-db[arrow]
cur.to_df()      # pandas DataFrame — pip install relate-db[pandas]
```

`cur.graph()` returns the result's graph entities — every `Node`,
`Relationship`, `Path` in the rows (nested values walked), de-duplicated
by id — as a `ResultGraph` (`nodes`, `relationships`, id-ordered). Nodes
and relationships expose `id`, `labels`/`type`, `properties`,
`element_id` (exactly Cypher's `elementId()`: `4:rl-id:n0` /
`5:rl-id:r0`, so `WHERE elementId(n) = $id` finds it again),
`items()`, and `start`/`end`; relationships add `start_node_element_id` /
`end_node_element_id`. This is viz-independent:
convert to networkx/igraph without a bridge dependency (see
`references/networkx-igraph.md`), or render with the optional
`relate.viz.to_visualization_graph(cur)` (neo4j-viz).

## The native API

`relate.Database` is the thin native handle under `connect()` — use it
for `execute_arrow()` (Arrow IPC stream bytes), engine lifecycle
(`flush`, explicit transactions), or its `QueryResult` (dict rows
plus `namespace` / `query_type` / `write_routed` / `bookmark` / `column_types` /
`notifications` / `plan`).
Everything ergonomic lives on the DB-API side; see
`references/native-api.md` for the comparison.

## Classification without execution (ADR-0773)

`conn.classify(statement, parameters=None)` plans a statement **as
sent** — parameters bound, nothing executed — and returns a
`ResultSummary` carrying the plan-derived `query_type`, the conservative
`write_routed` flag (ADR-0937: `True` for writes, schema statements,
constant-false dead writes and read-only `LOAD CSV`), the structured
`plan` and the plan-time `notifications`: the access gate's classifier.
`classify("PROFILE CREATE (n)")` answers `"w"` and creates nothing; a
syntax error raises the same mapped exception text `execute` reports (the
caller's own statement, no `EXPLAIN` prefix); classification never opens
a transaction. The native twin is `relate.Database.classify(query,
params=None)`, mirroring `execute`.

## Gotchas

- `:memory:` vanishes on close — use a path for durable work.
- **A folder store that names its codec opens with no codec argument** —
  `relate.yaml` `folder.codec: lines` (or `{name, version, sha256}`):
  importing `relate` registers the installed `kind: codec` extensions
  (`relate extension install`) as the codec provider. An uninstalled codec
  raises `folder codec 'F' is not available`; a package outside the pin
  (version, or executable SHA-256) raises `… does not match the store's
  pin`. The store never supplies a codec; only installed packages run.
- One writer per database; multiple read-only processes are fine.
- Connections are thread-affine (`threadsafety` 1): use one only on the
  thread that opened it — any other thread gets a `ProgrammingError` (not
  fatal for the owning thread), and a foreign-thread drop is safe. In
  threaded servers, own the connection on one dedicated worker thread (or
  use `:memory:` per thread). From asyncio, that thread is a
  `ThreadPoolExecutor(max_workers=1)`: open, query and close the connection
  through `loop.run_in_executor` on it (not `asyncio.to_thread`, whose worker
  varies per call); the query call releases the GIL.
- Errors carry the engine's classification on every `relate.Error`:
  `e.neo4j_code`, `e.gql_status`, `e.stage` (`compile`/`runtime`/
  `internal`) and `e.retryable` — retry a transaction only when
  `e.retryable` is true (a write-write conflict). All four are `None` on a
  binding-level misuse (closed connection, wrong thread). A statement the
  engine rejects at a source position also sets `e.line`, `e.column` and
  `e.offset` (1-based line and column, byte offset); they are `None`
  otherwise.
- Write counters live on `cursor.stats` (11 counters, zero-padded; Neo4j's
  counting: labels per node, every property write, schema DDL counted).
- Temporal values are `datetime` objects when stdlib carries them losslessly
  (microsecond-aligned, offset only); a value with sub-microsecond nanoseconds
  or an IANA zone name comes back as `relate.Temporal` — read `.text` (the
  engine's canonical ISO text, also `str()`), `.nanosecond`, `.zone_name`,
  `.offset_seconds`, or `.to_native()` for the lossy stdlib value. Nodes come
  back as rich `Node` objects, not dicts. A date or datetime with a year
  outside 1..=9999 (e.g. `date('+10000-01-01')`) comes back as its canonical
  ISO `str` (`"+10000-01-01"`), never a stdlib object.
- Durations are always `relate.Duration` (`.months`, `.days`,
  `.seconds`, `.nanoseconds`; `str()` is the ISO text) — never a
  `timedelta`, so `PT36H != P1DT12H`. `.to_timedelta()` is the explicit
  lossy projection (raises `ValueError` on months or sub-µs). Bind
  `relate.Duration(months=1)` for a month duration.
- Vectors are `relate.Vector` (`.coordinate_type`, `.dimension`,
  `.values`) at every depth, never a dict; a returned one binds back as a
  parameter. Build new ones in Cypher: `vector($list, 3)` stores the default
  FLOAT16 kind (coordinates round at ingest); `vector($list, 3, FLOAT32)`
  keeps FLOAT32 exactly.
- `bytes`/`bytearray` parameters bind the engine's byte array and come back
  as `bytes` (ADR-0915; before it they were a `list` of `int`). It can be
  stored as a node or relationship property; a list holding one cannot.

Full spec: https://github.com/relatedb/relate — `docs/api/python/`.
- **Statement timeout (ADR-0692):** `conn.statement_timeout = seconds` bounds each statement on the connection (`None`/`0` clears; the default is none). A statement past it raises `OperationalError` (`query timed out after …`); the connection stays usable. The budget covers parsing and planning as well as execution (ADR-0979).
- **Cancel (ADR-0906):** `conn.cancel()` ends the running statement and is the one connection method callable from another thread. The statement raises `OperationalError` (`query cancelled`); the connection stays usable. A cancel between statements does nothing, so repeat it until the statement returns; a no-op after `close()`.
- **Read-only statements and transactions (ADR-0887):** `conn.execute(q, params, read_only=True)` refuses a write for that statement; `conn.begin(read_only=True)` does so for a transaction until `commit()`/`rollback()`. A refused write raises `OperationalError` (`kind == "AccessMode"`, 42N02) at admission and writes nothing; it narrows only and never lifts a `read_only=True` handle. Pair with `statement_timeout` to run untrusted stored queries.
- **Memory charge (ADR-0042):** `conn.memory_usage()` returns `relate.MemoryUsage(used, limit)` — the logical graph+index bytes the `RELATE_LOGICAL_GRAPH_SIZE_LIMIT` cap is enforced on (a vector is `16 + 2|4|8·dim`), not RSS; `limit` is `None` when unlimited.
- **Safety limits (env, read at `connect()`):** there are no kwargs; set `RELATE_EXPRESSION_MEMORY_LIMIT` (default 256 MiB; `none`/`0` = no cap) or `RELATE_MAX_TRAVERSAL_DEPTH` (default 500, 1–10000) in `os.environ` **before** `relate.connect(...)`. Refusals say `--expression-memory-limit` / `--max-traversal-depth` (the CLI spelling) and raise `DataError` / `ProgrammingError`; the 1 000 000-pass nested-evaluation budget raises `OperationalError` and has no setting. An unbounded `*` is exempt from the traversal cap; only an explicit bound above it is refused.
